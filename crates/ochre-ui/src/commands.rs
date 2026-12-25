//! T3's composer command menu (`chat/ComposerCommandMenu.tsx`): `/` for commands, `$` for
//! skills and `:` for a skill's instructions as text, typed at the start of a word. Plus the rows compaction and fresh sessions leave in
//! the timeline (`TimelineSystemDivider`).

use ochre_wire::search_fold::fold_search;
use std::collections::HashMap;
use std::path::Path;

use ochre_i18n::{Msg, msg, t};
use rune::{El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::layout::tap;
use crate::platform::Platform;
use crate::view::glyph;

/// What picking a row does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pick {
    /// Replace the typed token with this text.
    Insert(String),
    /// `/model`: open the model picker.
    Model,
    /// `/clear`: the next message starts a fresh session.
    Clear,
    /// `/secret`: a key saved outside the chat.
    Secret,
    /// `/fork`: a new thread from the last reply.
    Fork,
    /// A row that cannot run now (a side chat that is not available): picking it does nothing.
    Disabled,
    /// An `@` file or folder: a chip that sends as T3's file link.
    File(String),
    /// An `@` thread: the thread chip's element and its label.
    Thread(String, String),
    /// A `#` pull request: the link it sends and its chip's label.
    PullRequest(String, String),
    /// A `:` skill: its instructions go into the draft as text.
    SkillText(String),
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) badge: Option<Msg>,
    pub(crate) pick: Pick,
    /// A file or folder row of the `@` menu shows its icon instead of `/` or `$`.
    pub(crate) icon: Option<&'static rune::Icon>,
}

/// T3's `SCRIPT_PUNCTUATION`: the marks a mention can follow without a space, as in `请看，@src`.
fn full_width_mark(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{303f}' | '\u{ff00}'..='\u{ffef}' | '،' | '؛' | '؟' | '۔')
        && !c.is_alphanumeric()
}

/// The word being typed when it opens the menu: its byte range and text.
pub(crate) fn trigger(text: &str, caret: usize) -> Option<(std::ops::Range<usize>, String)> {
    let caret = caret.min(text.len());
    let start = text[..caret].rfind(char::is_whitespace).map_or(0, |i| {
        i + text[i..].chars().next().map_or(1, char::len_utf8)
    });
    let word = &text[start..caret];
    let first = word.chars().next()?;
    // A path such as `/src/main.rs` is not a command.
    if first == '/' {
        return (!word[1..].contains('/')).then(|| (start..caret, word.to_owned()));
    }
    let found = |at: usize| Some((start + at..caret, word[at..].to_owned()));
    let before = |at: usize| word[..at].chars().next_back();
    let after_mark = |at: usize| before(at).is_none_or(full_width_mark);

    // T3's pull request trigger: `#` and then a number or words, as in `#123` or `(#fix-ui`.
    let number = |query: &str| {
        query
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
            && query.chars().next().is_none_or(char::is_alphanumeric)
    };
    if !matches!(first, '@' | '$')
        && let Some(at) = word.rfind('#')
        && before(at).is_none_or(|c| "([{".contains(c) || full_width_mark(c))
        && number(&word[at + 1..])
    {
        return found(at);
    }
    // `$` for a skill, or T3's text expander `:` alone or before a letter, digit, `_` or `-`,
    // so `12:30` and `:)` are no skills.
    let skill = word
        .char_indices()
        .rev()
        .find(|&(at, c)| matches!(c, '$' | ':') && after_mark(at));
    if let Some((at, sign)) = skill {
        let query = &word[at + 1..];
        let next = query.chars().next();
        let marked = query.chars().any(full_width_mark);
        if sign == ':' && !marked && next.is_none_or(|c| c.is_alphanumeric() || "_-".contains(c)) {
            return found(at);
        }
        // `$5` is an amount, not a skill.
        if sign == '$' && !marked {
            return (!next.is_some_and(|c| c.is_ascii_digit()))
                .then_some(())
                .and_then(|()| found(at));
        }
    }
    // T3's path trigger: workspace files and folders. A full-width mark before a later `@`
    // begins the next mention, while one inside a file name stays in it.
    let at = word
        .match_indices('@')
        .rev()
        .map(|(at, _)| at)
        .find(|&at| before(at).is_some_and(full_width_mark))
        .or_else(|| (first == '@').then_some(0))
        .or_else(|| word.starts_with("(@").then_some(1))?;
    // The `)` that closes `(@src/a.ts)` ends the mention; `(@app/(home)/a.ts` keeps its own pair.
    let query = &word[at + 1..];
    if before(at) == Some('(') && query.matches(')').count() > query.matches('(').count() {
        return None;
    }
    found(at)
}

/// T3's ranking: exact, prefix, word boundary, contains, then in-order letters.
pub(crate) fn rank(name: &str, query: &str) -> Option<u32> {
    let (name, query) = (fold_search(name), fold_search(query));
    if query.is_empty() || name == query {
        return Some(0);
    }
    if name.starts_with(&query) {
        return Some(2);
    }
    if name
        .match_indices(&query)
        .any(|(i, _)| name[..i].ends_with(['-', '_', ':', ' ']))
    {
        return Some(4);
    }
    if name.contains(&query) {
        return Some(6);
    }
    let mut chars = name.chars();
    query.chars().all(|q| chars.any(|c| c == q)).then_some(100)
}

/// Short descriptions for Claude Code's own commands (its `init` lists names only).
fn describe(command: &str) -> String {
    match command {
        "init" => t!("Create a CLAUDE.md for this project"),
        "review" => t!("Review a pull request"),
        "context" => t!("Show what is using the context window"),
        "cost" => t!("Show the token cost of this session"),
        "memory" => t!("Edit Claude's memory files"),
        "pr-comments" => t!("Get comments from a pull request"),
        "security-review" => t!("Review pending changes for security issues"),
        "todos" => t!("List the current todo items"),
        "autocompact" => t!("Set when the conversation compacts itself"),
        "usage-limits" => t!("Show this provider's usage limits"),
        _ => t!("Run provider command"),
    }
}

/// The menu for `token` (`/…`, `$…` or `:…`). `at_start` is the token beginning the message; `rest`
/// says whether anything else was typed (T3 offers `/compact` only alone).
#[allow(clippy::too_many_arguments)]
pub(crate) fn entries(
    token: &str,
    at_start: bool,
    alone: bool,
    has_messages: bool,
    commands: &[String],
    skills: &[(String, String)],
    side: Option<Option<Msg>>,
    fork: bool,
) -> Vec<Entry> {
    let (kind, query) = token.split_at(1);
    let skill = |(name, description): &(String, String)| Entry {
        name: name.clone(),
        description: if description.is_empty() {
            t!("Run provider skill")
        } else {
            description.clone()
        },
        badge: Some(msg!("Skill")),
        pick: Pick::Insert(format!("${name} ")),
        icon: None,
    };
    let mut all: Vec<Entry> = Vec::new();
    if kind == "$" {
        all.extend(skills.iter().map(skill));
    } else if kind == ":" {
        all.extend(skills.iter().map(|s| Entry {
            pick: Pick::SkillText(s.0.clone()),
            ..skill(s)
        }));
    } else {
        all.push(Entry {
            name: "model".into(),
            description: t!("Switch response model for this thread"),
            badge: None,
            pick: Pick::Model,
            icon: None,
        });
        all.push(Entry {
            name: "secret".into(),
            description: t!("Add a key or password, kept out of chat"),
            badge: None,
            pick: Pick::Secret,
            icon: None,
        });
        if at_start {
            // T3 lists `/side` and `/btw` where side chats are offered; a reason that stops one
            // shows in place of its description.
            for (name, said) in [
                ("side", msg!("Ask a side question in a new side chat")),
                ("btw", msg!("Same as /side")),
            ] {
                if let Some(reason) = side {
                    all.push(Entry {
                        name: name.into(),
                        description: reason.unwrap_or(said).text(),
                        badge: None,
                        pick: if reason.is_some() {
                            Pick::Disabled
                        } else {
                            Pick::Insert(format!("/{name} "))
                        },
                        icon: None,
                    });
                }
            }
            if fork {
                all.push(Entry {
                    name: "fork".into(),
                    description: t!("Fork from the last response"),
                    badge: None,
                    pick: Pick::Fork,
                    icon: None,
                });
            }
            if has_messages {
                all.push(Entry {
                    name: "clear".into(),
                    description: t!("Start a fresh session; earlier messages stay visible"),
                    badge: None,
                    pick: Pick::Clear,
                    icon: None,
                });
            }
            if alone {
                all.push(Entry {
                    name: "compact".into(),
                    description: t!("Summarize the conversation and reduce context usage"),
                    badge: None,
                    pick: Pick::Insert("/compact ".into()),
                    icon: None,
                });
            }
            let skill_names: Vec<&str> = skills.iter().map(|(n, _)| n.as_str()).collect();
            all.extend(
                commands
                    .iter()
                    .filter(|c| {
                        !matches!(
                            c.as_str(),
                            "model" | "secret" | "clear" | "compact" | "fork"
                        )
                    })
                    .filter(|c| !skill_names.contains(&c.as_str()))
                    .map(|c| Entry {
                        name: c.clone(),
                        description: describe(c),
                        badge: None,
                        pick: Pick::Insert(format!("/{c} ")),
                        icon: None,
                    }),
            );
        }
        all.extend(skills.iter().map(skill));
    }
    let mut ranked: Vec<(u32, usize, Entry)> = all
        .into_iter()
        .enumerate()
        .filter_map(|(i, e)| rank(&e.name, query).map(|r| (r, i, e)))
        .collect();
    ranked.sort_by_key(|(r, i, _)| (*r, *i));
    ranked.into_iter().map(|(_, _, e)| e).collect()
}

/// Skill descriptions from their `SKILL.md` front matter: the user's and the project's skills.
pub(crate) fn skill_descriptions(
    platform: &dyn Platform,
    project_root: &Path,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let config = platform
        .env("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| platform.home_dir().map(|h| h.join(".claude")));
    let roots = [
        config.map(|c| c.join("skills")),
        Some(project_root.join(".claude").join("skills")),
    ];
    for root in roots.into_iter().flatten() {
        let Ok(dirs) = platform.list_dir(&root) else {
            continue;
        };
        for dir in dirs {
            let Ok(bytes) = platform.read(&dir.path.join("SKILL.md")) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let name = dir.name;
            if let Some(d) = front_matter(&text, "description") {
                out.entry(name).or_insert(d);
            }
        }
    }
    out
}

fn front_matter(text: &str, key: &str) -> Option<String> {
    let body = text.strip_prefix("---")?;
    let end = body.find("\n---")?;
    body[..end].lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']).to_owned())
    })
}

/// The menu above the composer input.
pub(crate) fn menu(
    state: &AppState,
    list: &[Entry],
    kit: &Kit,
    pane: &crate::composer::Pane,
) -> El {
    let active = state.cs().command_active.min(list.len().saturating_sub(1));
    let mut rows = col().w_full().gap(1.0);
    for (index, entry) in list.iter().enumerate() {
        let pick = entry.pick.clone();
        rows = rows.child(
            row()
                .key(state.ckey(&format!("command-{index}")))
                .role("option")
                .label(entry.name.clone())
                .w_full()
                .h(tap(28.0))
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.sm)
                .fill(if index == active {
                    kit.c.layer_03
                } else {
                    rune::Color::TRANSPARENT
                })
                .on_hover(crate::composer::act(pane, move |state: &mut AppState| {
                    state.cs_mut().command_active = index
                }))
                .on_press_tx(crate::composer::act_tx(
                    pane,
                    move |state: &mut AppState, tx: &mut Tx| state.pick_command(pick.clone(), tx),
                ))
                .children(entry.icon.map(|i| glyph(i, 14.0, kit.c.icon_muted)))
                .child(
                    text(match entry.icon {
                        Some(_) => entry.name.clone(),
                        None => format!(
                            "{}{}",
                            match (&entry.pick, entry.badge.is_some()) {
                                (Pick::SkillText(_), _) => ":",
                                (_, true) => "$",
                                _ => "/",
                            },
                            entry.name
                        ),
                    })
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .max_w(260.0)
                    .truncate(),
                )
                .child(
                    text(entry.description.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_faint)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .children(entry.badge.map(|b| {
                    text(b.text())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .px(6.0)
                        .radius(kit.radius.sm)
                        .fill(kit.c.text_base.alpha(0.07))
                })),
        );
    }
    if list.is_empty() {
        let token = crate::commands::trigger(&state.cs().edit.text, state.cs().edit.focus)
            .map(|(_, token)| token)
            .unwrap_or_default();
        let mentions = token.starts_with('@');
        let searching = mentions && state.cs().mention_search.is_none();
        rows = rows.child(
            text(if let Some(query) = token.strip_prefix('#') {
                state.pull_request_empty(query)
            } else if searching {
                t!("Searching workspace files...")
            } else if mentions {
                t!("No matching files or folders.")
            } else {
                t!("No matching command.")
            })
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .px(8.0)
            .py(6.0),
        );
    }
    col()
        .key(state.ckey("command-menu"))
        .w_full()
        .padding(6.0)
        .radius(kit.radius.lg)
        .fill(kit.c.surface_float)
        .border(1.0, kit.c.border_muted)
        .child(
            col()
                .w_full()
                .max_h(288.0)
                .scroll(rune::ScrollSpec::default())
                .child(rows),
        )
}

/// T3's `serializeComposerFileLink`: `[name](./path)`, the name's Markdown escaped and the
/// path percent-encoded as `encodeURI` does, plus `( ) & # ? \`.
pub(crate) fn file_link(path: &str) -> String {
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path);
    let mut label = String::new();
    for c in name.chars() {
        match c {
            '[' => label.push_str("&#91;"),
            ']' => label.push_str("&#93;"),
            '\\' | '*' | '_' | '~' | '&' => {
                label.push('\\');
                label.push(c);
            }
            c => label.push(c),
        }
    }
    let mut destination = String::new();
    for b in path.bytes() {
        let keep = b.is_ascii_alphanumeric() || b"-_.!~*';,/:@=+$".contains(&b);
        if keep {
            destination.push(b as char);
        } else {
            destination.push_str(&format!("%{b:02X}"));
        }
    }
    format!("[{label}](./{destination})")
}

/// The text a composer sends: each chip replaced by what it stands for (its id), review
/// comments and assistant quotes in T3's provider form.
pub(crate) fn serialize(edit: &rune::TextEdit) -> String {
    crate::review::to_wire(&edit.text, edit.pills())
}

/// Puts `text` in the composer with T3's file links and terminal context blocks as chips again,
/// as a draft, the stash or an edited message held them.
pub(crate) fn restore(edit: &mut rune::TextEdit, text: &str) {
    let (text, chips) = chips(text);
    edit.replace_text(&text);
    for (range, id, label) in chips.into_iter().rev() {
        edit.replace_with_pill(range, id, &label);
    }
    let end = edit.text.len();
    edit.set_caret(end);
}

/// What [`restore`] makes of sent text: the text without T3's trailing context blocks, and the
/// chips in it (range, id, label), in order.
pub(crate) fn chips(text: &str) -> (String, Vec<(std::ops::Range<usize>, String, String)>) {
    let (body, mut chips) = crate::review::parse_wire(text);
    let text = body.as_str();
    let taken = |chips: &[(std::ops::Range<usize>, String, String)], at: usize| {
        chips.iter().any(|(r, _, _)| r.contains(&at))
    };
    for (range, name) in crate::pasted_secret::references(text) {
        if !taken(&chips, range.start) {
            let label = name.to_owned();
            chips.push((range.clone(), text[range].to_owned(), label));
        }
    }
    let mut named: Vec<(String, String)> = Vec::new();
    for link in ochre_wire::attachments::references(text) {
        if !taken(&chips, link.range.start) {
            let label = match named.iter().find(|(file, _)| *file == link.file) {
                Some((_, label)) => label.clone(),
                None => crate::inline_attachments::chip_label_among(
                    &link.label,
                    named.iter().map(|(_, label)| label.as_str()),
                ),
            };
            named.push((link.file.clone(), label.clone()));
            chips.push((link.range.clone(), text[link.range].to_owned(), label));
        }
    }
    let (open, close) = ("<terminal_context>\n- ", "</terminal_context>");
    let mut at = 0;
    while let Some(found) = text[at..].find(open) {
        let start = at + found;
        let Some(len) = text[start..].find(close) else {
            break;
        };
        let end = start + len + close.len();
        let block = &text[start..end];
        if taken(&chips, start) {
            at = end;
            continue;
        }
        let label = block[open.len()..]
            .lines()
            .next()
            .unwrap_or_default()
            .trim_end_matches(':')
            .to_owned();
        // Old drafts held the legacy block: it comes back as T3's terminal chip.
        let id = format!("legacy-{start}");
        match crate::review::TerminalContext::from_legacy(&id, block) {
            Some(t) => chips.push((start..end, t.element(), t.label())),
            None => chips.push((start..end, block.to_owned(), label)),
        }
        at = end;
    }
    let mut at = 0;
    while let Some(found) = text[at..].find("](") {
        let mid = at + found;
        at = mid + 2;
        if !is_file_destination(&text[mid + 2..]) {
            continue;
        }
        let close_at = text[mid..].find(')').map(|n| mid + n);
        let open_at = text[..mid].rfind('[');
        let (Some(open_at), Some(close_at)) = (open_at, close_at) else {
            continue;
        };
        let raw = &text[open_at + 1..mid];
        if raw.contains(['\n', ']']) || taken(&chips, open_at) {
            continue;
        }
        let label = raw
            .replace("&#91;", "[")
            .replace("&#93;", "]")
            .replace(['\\'], "");
        chips.push((
            open_at..close_at + 1,
            text[open_at..close_at + 1].to_owned(),
            label,
        ));
        at = close_at + 1;
    }
    chips.sort_by_key(|(r, _, _)| r.start);
    (body, chips)
}

/// A file link's destination: relative to the workspace (`./`), or absolute as triage's playbook
/// link is (`/...`, or a drive path `C:...`, percent-encoded).
fn is_file_destination(rest: &str) -> bool {
    let b = rest.as_bytes();
    rest.starts_with("./")
        || rest.starts_with('/')
        || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] != b')')
}

/// A chip's icon: a terminal for terminal context, else the linked file's.
pub(crate) fn chip_icon(id: &str) -> Option<&'static rune::Icon> {
    if crate::pasted_secret::is_reference(id) {
        return Some(&crate::icons::LOCK);
    }
    if let Some(link) = crate::inline_attachments::of_chip(id) {
        return Some(match ochre_wire::attachments::image_type(&link.file) {
            Some(_) => &crate::icons::IMAGE,
            None => rune_kit::file_icon(&link.label),
        });
    }
    if id.starts_with("<terminal_context>") {
        return Some(&crate::icons::TERMINAL_SQUARE);
    }
    match crate::review::chip_kind(id) {
        Some(crate::review::ChipKind::Review(_)) => return Some(&crate::icons::MESSAGE_CIRCLE),
        Some(crate::review::ChipKind::Citation) => return Some(&crate::icons::QUOTE),
        Some(crate::review::ChipKind::Terminal(_)) => {
            return Some(&crate::icons::TERMINAL_SQUARE);
        }
        Some(crate::review::ChipKind::Thread(_)) => return Some(&crate::icons::MESSAGES_SQUARE),
        Some(crate::review::ChipKind::Preview(_) | crate::review::ChipKind::Element(_)) => {
            return Some(&crate::icons::MOUSE_POINTER_CLICK);
        }
        None => {}
    }
    let path = id.rsplit_once("](").map(|(_, p)| p.trim_end_matches(')'))?;
    Some(if path.ends_with('/') {
        &crate::icons::FOLDER
    } else {
        rune_kit::file_icon(path)
    })
}

/// The `@` menu's rows: workspace files and folders, the search's order kept.
pub(crate) fn mention_entries(found: &[ochre_wire::Entry]) -> Vec<Entry> {
    found
        .iter()
        .map(|e| {
            let (parent, name) = e.path.rsplit_once('/').unwrap_or(("", &e.path));
            let dir = e.kind == ochre_wire::EntryKind::Directory;
            Entry {
                name: name.to_owned(),
                description: parent.to_owned(),
                badge: None,
                pick: Pick::File(e.path.clone()),
                icon: Some(if dir {
                    &crate::icons::FOLDER
                } else {
                    rune_kit::file_icon(name)
                }),
            }
        })
        .collect()
}

/// T3's compaction counts: `968K`, `21.9K`, `1.25M`.
pub(crate) fn compact_tokens(n: u64) -> String {
    let (value, unit) = match n {
        n if n < 1000 => return n.to_string(),
        n if n < 1_000_000 => (n as f64 / 1e3, "K"),
        n if n < 1_000_000_000 => (n as f64 / 1e6, "M"),
        n => (n as f64 / 1e9, "B"),
    };
    let digits = if value < 10.0 {
        2
    } else if value < 100.0 {
        1
    } else {
        0
    };
    let s = format!("{value:.digits$}");
    let s = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    };
    format!("{s}{unit}")
}

/// T3's centered divider row: rules on both sides of a small label.
pub(crate) fn divider(key: String, icon: &'static rune::Icon, label: String, kit: &Kit) -> El {
    let rule = || {
        el().grow(1.0)
            .h(1.0)
            .fill(kit.c.border_base.alpha(0.7 * kit.c.border_base.a))
    };
    row()
        .key(key)
        .role("separator")
        .w_full()
        .py(4.0)
        .gap(12.0)
        .center_y()
        .child(rule())
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(glyph(icon, 12.0, kit.c.text_muted))
                .child(text(label).font(kit.ty.small).color(kit.c.text_muted)),
        )
        .child(rule())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_colon_word_opens_the_skill_text_menu_but_times_and_smileys_do_not() {
        let token = |text: &str| super::trigger(text, text.len()).map(|(_, t)| t);
        assert_eq!(token("use :review").as_deref(), Some(":review"));
        assert_eq!(token(":").as_deref(), Some(":"));
        assert_eq!(token(":2fa").as_deref(), Some(":2fa"));
        assert_eq!(token("at 12:30"), None);
        assert_eq!(token("smile :)"), None);
        assert_eq!(token("pause :..."), None);
    }

    #[test]
    fn a_hash_word_opens_the_pull_request_menu() {
        let token = |text: &str| super::trigger(text, text.len()).map(|(_, t)| t);
        assert_eq!(token("see #12").as_deref(), Some("#12"));
        assert_eq!(token("see #").as_deref(), Some("#"));
        assert_eq!(token("see #fix-ui").as_deref(), Some("#fix-ui"));
        assert_eq!(token("see #-x"), None);
        assert_eq!(token("see #12.5"), None);
        assert_eq!(token("see abc"), None);
    }

    use super::*;

    #[test]
    fn mentions_link_files_as_t3_does() {
        assert_eq!(trigger("see @ma", 7), Some((4..7, "@ma".to_owned())));
        assert_eq!(super::file_link("src/main.rs"), "[main.rs](./src/main.rs)");
        assert_eq!(
            super::file_link("docs/my notes_[1].md"),
            r"[my notes\_&#91;1&#93;.md](./docs/my%20notes_%5B1%5D.md)"
        );
        assert_eq!(
            super::file_link("a#b(c).rs"),
            "[a#b(c).rs](./a%23b%28c%29.rs)"
        );
    }

    #[test]
    fn chips_send_as_their_links() {
        let mut edit = rune::TextEdit::default();
        edit.replace_text("look at @ma");
        edit.replace_with_pill(8..11, super::file_link("src/main.rs"), "main.rs");
        edit.insert(" please");
        assert_eq!(edit.text, "look at main.rs please");
        assert_eq!(
            super::serialize(&edit),
            "look at [main.rs](./src/main.rs) please"
        );
        assert!(super::chip_icon("[main.rs](./src/main.rs)").is_some());
    }

    #[test]
    fn absolute_links_are_chips_and_send_as_written() {
        for link in [
            "[triage-playbook.md](C:%5CUsers%5Ct%5Ctriage-playbook.md)",
            "[triage-playbook.md](/home/t/triage-playbook.md)",
        ] {
            let sent = format!("Read {link} and follow it. ");
            let mut edit = rune::TextEdit::default();
            super::restore(&mut edit, &sent);
            assert_eq!(edit.text, "Read triage-playbook.md and follow it. ");
            assert_eq!(super::serialize(&edit), sent);
            assert!(super::chip_icon(link).is_some());
        }
        // Web links stay text.
        let (_, chips) = super::chips("[a](https://x.dev) [b](d:)");
        assert!(chips.is_empty());
    }

    #[test]
    fn restored_text_gets_its_chips_back() {
        let mut edit = rune::TextEdit::default();
        let sent = "see [main.rs](./src/main.rs) and
<terminal_context>
- Terminal 1 line 2:
  ok
</terminal_context> now";
        super::restore(&mut edit, sent);
        assert_eq!(
            edit.text,
            "see main.rs and
Terminal 1 line 2 now"
        );
        // An old draft's block comes back as T3's terminal chip and sends T3's form.
        let wire = super::serialize(&edit);
        assert!(wire.starts_with(
            "see [main.rs](./src/main.rs) and\n[Terminal: Terminal 1 line 2; ref=terminal_"
        ));
        assert!(wire.ends_with("terminal: Terminal 1\n2 | ok\n</context>\n</t3_context>"));
        let mut again = rune::TextEdit::default();
        super::restore(&mut again, &wire);
        assert_eq!(again.text, edit.text);
        assert_eq!(super::serialize(&again), wire);
    }

    #[test]
    fn a_saved_keys_reference_is_a_chip_again() {
        let file = format!("C:\\o\\secrets\\files\\{}", "0a".repeat(16));
        let sent = format!(
            "try {} now",
            crate::pasted_secret::reference("TOKEN", &file)
        );
        let mut edit = rune::TextEdit::default();
        super::restore(&mut edit, &sent);
        assert_eq!(edit.text, "try TOKEN now");
        assert_eq!(super::serialize(&edit), sent);
        assert!(super::chip_icon(edit.pills().next().expect("a chip").1).is_some());
    }

    #[test]
    fn triggers_start_words_and_skip_paths_and_amounts() {
        assert_eq!(trigger("/com", 4).map(|t| t.1), Some("/com".into()));
        assert_eq!(trigger("fix it $rev", 11).map(|t| t.1), Some("$rev".into()));
        assert_eq!(trigger("see /src/main.rs", 16), None);
        assert_eq!(trigger("costs $5", 8), None);
        assert_eq!(trigger("a/b", 3), None);
    }

    #[test]
    fn a_mention_starts_after_an_opening_parenthesis_and_full_width_punctuation() {
        let found = |text: &str| trigger(text, text.len()).map(|(r, t)| (r.start, t));
        assert_eq!(found("see (@src"), Some((5, "@src".into())));
        assert_eq!(
            found("(@app/(home)/a.ts"),
            Some((1, "@app/(home)/a.ts".into()))
        );
        assert_eq!(found("(@src/app.ts)"), None);
        assert_eq!(found("foo(@bar"), None);
        assert_eq!(found("\u{770b}\u{ff0c}@src"), Some((6, "@src".into())));
        assert_eq!(
            found("@a\u{ff0c}b"),
            Some((0, "@a\u{ff0c}b".into())),
            "a mark inside a name stays"
        );
        assert_eq!(
            found("\u{8bf7}\u{7528}\u{ff0c}$review"),
            Some((9, "$review".into()))
        );
        assert_eq!(found("\u{770b}\u{ff0c}#123"), Some((6, "#123".into())));
        assert_eq!(found("(#fix-ui"), Some((1, "#fix-ui".into())));
    }

    #[test]
    fn menus_match_names_typed_without_accents() {
        assert_eq!(super::rank("R\u{e9}sum\u{e9}r", "resu"), Some(2));
        assert_eq!(super::rank("resume", "r\u{e9}su"), Some(2));
    }

    #[test]
    fn menus_rank_and_offer_t3s_built_ins() {
        let skills = vec![("review-pr".to_owned(), "Review a PR".to_owned())];
        let commands = vec![
            "compact".to_owned(),
            "init".to_owned(),
            "review-pr".to_owned(),
        ];
        let names = |t: &str, start, alone, msgs| -> Vec<String> {
            entries(t, start, alone, msgs, &commands, &skills, None, false)
                .into_iter()
                .map(|e| e.name)
                .collect()
        };
        assert_eq!(
            names("/", true, true, true),
            ["model", "secret", "clear", "compact", "init", "review-pr"]
        );
        assert_eq!(
            names("/", true, false, false),
            ["model", "secret", "init", "review-pr"]
        );
        assert_eq!(
            names("/", false, false, true),
            ["model", "secret", "review-pr"],
            "mid-message: model, secrets and skills"
        );
        assert_eq!(names("/in", true, true, true), ["init"]);
        assert_eq!(names("$rev", false, false, true), ["review-pr"]);
        assert_eq!(compact_tokens(968_000), "968K");
        assert_eq!(compact_tokens(21_900), "21.9K");
        assert_eq!(compact_tokens(1_250_000), "1.25M");
        assert_eq!(compact_tokens(950), "950");
        assert_eq!(
            front_matter(
                "---\nname: x\ndescription: \"Does x\"\n---\nbody",
                "description"
            )
            .as_deref(),
            Some("Does x")
        );
    }
}
