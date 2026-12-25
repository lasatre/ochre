//! What the timeline says about tool calls, after T3's `client-runtime/src/work-log/presentation.ts`:
//! each call's kind and label, a group's summary ("Ran 2 commands and read 1 file"), and which
//! calls a visibility setting hides.

use std::cell::RefCell;
use std::collections::HashMap;

use ochre_core::{Item, ItemKind};
use ochre_i18n::t;
use ochre_wire::settings::{HiddenTools, ToolCalls};
use serde_json::Value;

use crate::command_label;
use crate::icons;
use crate::timeline_minimap::plain_text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Command,
    Read,
    Edit,
    CodeSearch,
    WebSearch,
    Other,
    Reasoning,
}

impl Kind {
    pub(crate) fn icon(self) -> &'static rune::Icon {
        match self {
            Kind::Command => &icons::TERMINAL,
            Kind::Read => &icons::EYE,
            Kind::Edit => &icons::PENCIL,
            Kind::CodeSearch => &icons::SEARCH,
            Kind::WebSearch => &icons::GLOBE,
            Kind::Other => &icons::WRENCH,
            Kind::Reasoning => &icons::BRAIN,
        }
    }

    /// T3's clause priority: commands and edits first, other tools last.
    fn priority(self) -> u8 {
        match self {
            Kind::Command | Kind::Edit => 0,
            Kind::Other => 2,
            _ => 1,
        }
    }
}

/// Claude Code's tool names, mapped onto T3's work-log kinds.
pub(crate) fn kind(item: &Item) -> Option<Kind> {
    match &item.kind {
        ItemKind::Reasoning { .. } => Some(Kind::Reasoning),
        ItemKind::ToolCall { .. } if crate::viewed_images::path(item).is_some() => Some(Kind::Read),
        ItemKind::ToolCall { name, .. } => Some(match name.as_str() {
            // Claude Code's names, and T3's own kinds for imported history.
            "Bash" | "BashOutput" | "PowerShell" | "command" | "command_execution" => Kind::Command,
            "Read" | "NotebookRead" => Kind::Read,
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "file_change" => Kind::Edit,
            "Grep" | "Glob" | "LS" | "file_search" => Kind::CodeSearch,
            "WebSearch" | "WebFetch" | "web_search" => Kind::WebSearch,
            _ => Kind::Other,
        }),
        _ => None,
    }
}

/// A field of the call's input; imported T3 calls keep their one value as a bare string.
fn input_str<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    match input {
        Value::String(s) => Some(s.as_str()),
        _ => input.get(key).and_then(Value::as_str),
    }
    .filter(|s| !s.is_empty())
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The file a read or edit touches, for counting distinct files.
fn file_of(item: &Item) -> Option<String> {
    if let Some(picture) = crate::viewed_images::path(item) {
        return Some(picture.to_owned());
    }
    match &item.kind {
        ItemKind::ToolCall { input, .. } => input_str(input, "file_path")
            .or_else(|| input_str(input, "notebook_path"))
            .map(str::to_owned),
        _ => None,
    }
}

thread_local! {
    static PROGRAMS: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
    static DISPLAYS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// Rows are drawn every frame and T3's parser reads the whole script, so each command is read once.
fn memoized<T: Clone>(
    cache: &'static std::thread::LocalKey<RefCell<HashMap<String, T>>>,
    command: &str,
    read: impl FnOnce(&str) -> T,
) -> T {
    if let Some(hit) = cache.with(|c| c.borrow().get(command).cloned()) {
        return hit;
    }
    let value = read(command);
    cache.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= 512 {
            c.clear();
        }
        c.insert(command.to_owned(), value.clone());
    });
    value
}

/// The command's program, for T3's live label "Running git"; none when the command names no
/// program worth showing (shell syntax, a lookup), which T3 words "Running command".
fn program(command: &str) -> Option<String> {
    memoized(&PROGRAMS, command, |c| {
        command_label::command_program_name(c, cfg!(windows))
    })
}

/// A command as its row shows it: the script inside a shell wrapper, on one line as T3's
/// single-line row folds the script's newlines.
fn command_text(command: &str) -> String {
    memoized(&DISPLAYS, command, |c| {
        command_label::command_display_text(c)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    })
}

/// The page a browser tool worked on: T3's `toolIcon` (`{"_tag": "website", "pageUrl"}`) in the
/// result of `preview_*` calls, shown as the page's icon in place of the tool's.
pub(crate) fn page_url(item: &Item) -> Option<String> {
    let ItemKind::ToolCall {
        name,
        output: Some(output),
        ..
    } = &item.kind
    else {
        return None;
    };
    if !name
        .rsplit("__")
        .next()
        .is_some_and(|n| n.starts_with("preview_"))
    {
        return None;
    }
    let result: Value = serde_json::from_str(output.trim()).ok()?;
    let icon = result.get("toolIcon")?;
    (icon["_tag"] == "website")
        .then(|| icon["pageUrl"].as_str())
        .flatten()
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        .map(str::to_owned)
}

/// Whether the call has finished (it has output).
pub(crate) fn finished(item: &Item) -> bool {
    matches!(
        &item.kind,
        ItemKind::ToolCall {
            output: Some(_),
            ..
        }
    )
}

pub(crate) fn failed(item: &Item) -> bool {
    matches!(&item.kind, ItemKind::ToolCall { is_error: true, .. })
}

/// One call's row label: the command, the file, the search, or the tool's name.
pub(crate) fn label(item: &Item) -> String {
    let ItemKind::ToolCall { name, input, .. } = &item.kind else {
        return t!("Thought", context = "noun, a reasoning step");
    };
    if let Some(label) = crate::tool_sentences::row_label(item) {
        return label;
    }
    if kind(item) == Some(Kind::CodeSearch)
        && let Some(label) = search_label(input)
    {
        return label;
    }
    let detail = match kind(item) {
        Some(Kind::Command) => input_str(input, "command").map(command_text),
        Some(Kind::Read | Kind::Edit) => file_of(item).map(|f| file_name(&f).to_owned()),
        Some(Kind::CodeSearch) => input_str(input, "path").map(str::to_owned),
        Some(Kind::WebSearch) => input_str(input, "query")
            .or_else(|| input_str(input, "url"))
            .map(str::to_owned),
        _ => None,
    };
    let Some(detail) = detail else {
        return name.clone();
    };
    match kind(item) {
        Some(Kind::Read) => t!("Read {detail}", detail = detail),
        Some(Kind::Edit) => t!("Edited {detail}", detail = detail),
        Some(Kind::CodeSearch) => t!("Searched {detail}", detail = detail),
        Some(Kind::WebSearch) => t!("Searched the web for {detail}", detail = detail),
        _ => detail,
    }
}

/// The call a running group's line names (T3's `latestRunningWork`). A batch of calls can be
/// running at once, and a read or search ends almost as it starts, so one that still looks running
/// beside another running call is waiting for it and gives way.
pub(crate) fn live_item(items: &[Item]) -> Option<&Item> {
    let running = |i: &&Item| matches!(&i.kind, ItemKind::ToolCall { output: None, .. });
    let lookup = |i: &&Item| matches!(kind(i), Some(Kind::Read | Kind::CodeSearch));
    items
        .iter()
        .rev()
        .filter(running)
        .find(|i| !lookup(i))
        .or_else(|| items.iter().rev().find(running))
        .or_else(|| items.last())
}

/// T3's `formatSearchToolLabel`: the term, and where it was looked for (a path's last part, else
/// the glob it was filtered by).
fn search_label(input: &Value) -> Option<String> {
    let field = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let first = |keys: &[&str]| keys.iter().find_map(|k| field(k));
    let query = first(&["pattern", "query", "searchTerm", "regex", "grep", "needle"]);
    let glob = first(&[
        "glob",
        "globPattern",
        "glob_pattern",
        "include",
        "filePattern",
        "file_pattern",
    ]);
    let target = first(&[
        "path",
        "target_directory",
        "targetDirectory",
        "directory",
        "cwd",
        "root",
    ])
    .and_then(|p| {
        p.rsplit(['/', '\\'])
            .find(|part| !part.is_empty() && *part != ".")
    });
    Some(match (query, glob, target) {
        (Some(query), _, _) if target.or(glob).is_some() => t!(
            "Searched {query} in {target}",
            query = query,
            target = target.or(glob).unwrap_or_default()
        ),
        (None, Some(glob), Some(target)) => t!(
            "Searched files {glob} in {target}",
            glob = glob,
            target = target
        ),
        (None, Some(glob), None) => t!("Searched files {glob}", glob = glob),
        (Some(query), _, _) => t!("Searched {detail}", detail = query),
        (None, None, Some(target)) => t!("Searched in {target}", target = target),
        (None, None, None) => return None,
    })
}

/// T3's live label for the newest call of a running group.
pub(crate) fn live_label(item: &Item) -> String {
    let ItemKind::ToolCall { input, name, .. } = &item.kind else {
        return t!("Thinking");
    };
    if let Some(label) = crate::tool_sentences::row_label(item) {
        return label;
    }
    let command = match kind(item) {
        Some(Kind::Command) => input_str(input, "command").filter(|c| !c.trim().is_empty()),
        _ => None,
    };
    let status = if !finished(item) {
        Status::Running
    } else if failed(item) {
        Status::Failed
    } else {
        Status::Ran
    };
    match command.map(program) {
        Some(None) => match status {
            Status::Running => t!("Running command"),
            Status::Failed => t!("Failed command"),
            Status::Ran => t!("Ran command"),
        },
        Some(Some(program)) => status.with(&program),
        None => status.with(name),
    }
}

/// The newest thought with something to show, which a live group previews above its line.
pub(crate) fn thought(items: &[Item]) -> Option<&str> {
    items.iter().rev().find_map(|i| match &i.kind {
        ItemKind::Reasoning { text } if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    })
}

/// T3's `liveThoughtLine`: the newest finished `**Heading**` of a thought, else its first
/// sentence, without markup.
pub(crate) fn thought_line(thought: &str) -> String {
    if let Some(heading) = latest_heading(thought) {
        return plain_text(heading);
    }
    let end = thought
        .char_indices()
        .nth(8192)
        .map_or(thought.len(), |(at, _)| at);
    let text = plain_text(&thought[..end]);
    first_sentence(&text).to_owned()
}

/// A line that is one bold span; T3's providers head each section of a thought this way.
fn heading_line(line: &str) -> Option<&str> {
    let line = line.trim_end();
    let inner = line.strip_prefix("**")?.strip_suffix("**")?;
    (!inner.is_empty() && !inner.contains('*')).then_some(inner)
}

fn latest_heading(thought: &str) -> Option<&str> {
    let start = thought.trim_start();
    let mut heading = heading_line(start.lines().next()?)?;
    let mut fence: Option<(char, usize)> = None;
    // The unterminated last line may still be streaming (`**Note:**` before its sentence).
    for line in start.split_inclusive('\n').filter(|l| l.ends_with('\n')) {
        let body = line.trim_start();
        let marker = body.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = marker.map_or(0, |m| body.chars().take_while(|c| *c == m).count());
        let info = &body[run..];
        match (fence, marker) {
            (None, Some(m)) if run >= 3 && (m == '~' || !info.contains('`')) => {
                fence = Some((m, run));
            }
            (Some((open, len)), Some(m)) if m == open && run >= len && info.trim().is_empty() => {
                fence = None;
            }
            (None, _) if line.len() - body.len() <= 3 => {
                heading = heading_line(body).unwrap_or(heading);
            }
            _ => {}
        }
    }
    Some(heading)
}

fn first_sentence(text: &str) -> &str {
    let closer = |c: char| "\"'\u{201d}\u{2019})\u{ff09}\u{300d}\u{300f}".contains(c);
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let wide = "\u{3002}\u{ff01}\u{ff1f}".contains(c);
        if !wide && !".?!".contains(c) {
            continue;
        }
        let mut end = at + c.len_utf8();
        if let Some(&(i, next)) = chars.peek()
            && closer(next)
        {
            end = i + next.len_utf8();
        }
        // CJK sentences end in full-width marks with no space after them.
        if wide || text[end..].starts_with(char::is_whitespace) {
            return &text[..end];
        }
    }
    text
}

#[derive(Clone, Copy)]
enum Status {
    Running,
    Failed,
    Ran,
}

impl Status {
    fn with(self, program: &str) -> String {
        match self {
            Status::Running => t!("Running {program}", program = program),
            Status::Failed => t!("Failed {program}", program = program),
            Status::Ran => t!("Ran {program}", program = program),
        }
    }
}

/// One clause of a group summary: a kind of work, or one of T3's own pull request, CI and
/// issue tools, which T3 words per tool ("Opened 1 pull request").
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clause {
    Kind(Kind),
    Tool(&'static str),
}

impl Clause {
    fn of(item: &Item) -> Option<Self> {
        crate::tool_sentences::summary_action(item)
            .map(Clause::Tool)
            .or_else(|| kind(item).map(Clause::Kind))
    }

    /// T3's clause priority: commands and edits first, other tools last.
    fn priority(self) -> u8 {
        match self {
            Clause::Kind(k) => k.priority(),
            Clause::Tool(_) => 1,
        }
    }
}

/// T3's group summary: at most two clauses (commands and edits first), the rest as "other
/// actions", joined into "Ran 2 commands and read 1 file".
pub(crate) fn summary(items: &[Item]) -> String {
    let mut clauses: Vec<(Clause, usize, String)> = Vec::new();
    let mut seen: Vec<Clause> = Vec::new();
    for item in items {
        if let Some(c) = Clause::of(item)
            && !seen.contains(&c)
        {
            seen.push(c);
        }
    }
    if seen == [Clause::Kind(Kind::Reasoning)] {
        return if items.len() == 1 {
            t!("Thought", context = "noun, a reasoning step")
        } else {
            t!("Thought (×{count})", count = items.len())
        };
    }
    for (order, c) in seen.iter().copied().enumerate() {
        let of_kind: Vec<&Item> = items.iter().filter(|i| Clause::of(i) == Some(c)).collect();
        let distinct_files = |list: &[&Item]| {
            let mut files: Vec<String> = list.iter().filter_map(|i| file_of(i)).collect();
            files.sort();
            files.dedup();
            files
                .len()
                .max(usize::from(files.is_empty() && !list.is_empty()))
        };
        let text = match c {
            Clause::Tool(action) => crate::tool_sentences::summarize(action, &of_kind),
            Clause::Kind(Kind::Reasoning) => continue,
            Clause::Kind(Kind::Command) => t!(
                "{count, plural, one {Ran {count} command} other {Ran {count} commands}}",
                count = of_kind.len()
            ),
            Clause::Kind(Kind::Read) => t!(
                "{count, plural, one {Read {count} file} other {Read {count} files}}",
                count = distinct_files(&of_kind)
            ),
            Clause::Kind(Kind::Edit) => t!(
                "{count, plural, one {Changed {count} file} other {Changed {count} files}}",
                count = distinct_files(&of_kind)
            ),
            Clause::Kind(Kind::CodeSearch) => t!(
                "{count, plural, one {Searched code {count} time} other {Searched code {count} times}}",
                count = of_kind.len()
            ),
            Clause::Kind(Kind::WebSearch) => t!(
                "{count, plural, one {Searched the web {count} time} other {Searched the web {count} times}}",
                count = of_kind.len()
            ),
            Clause::Kind(Kind::Other) => t!(
                "{count, plural, one {Used {count} tool} other {Used {count} tools}}",
                count = of_kind.len()
            ),
        };
        clauses.push((c, order, text));
    }
    let mut kept = clauses.clone();
    kept.sort_by_key(|(c, order, _)| (c.priority(), *order));
    let rest: usize = kept
        .iter()
        .skip(2)
        .map(|(c, _, _)| items.iter().filter(|i| Clause::of(i) == Some(*c)).count())
        .sum();
    kept.truncate(2);
    kept.sort_by_key(|(_, order, _)| *order);
    let mut parts: Vec<String> = kept.into_iter().map(|(_, _, t)| t).collect();
    if rest > 0 {
        parts.push(t!(
            "{count, plural, one {Performed {count} other action} other {Performed {count} other actions}}",
            count = rest
        ));
    }
    for part in parts.iter_mut().skip(1) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            *part = first.to_lowercase().chain(chars).collect();
        }
    }
    match parts.as_slice() {
        [] => t!("Worked"),
        [one] => one.clone(),
        [a, b] => t!(
            "{first} and {second}",
            first = a.as_str(),
            second = b.as_str()
        ),
        [init @ .., last] => t!(
            "{items}, and {last}",
            items = init.join(", "),
            last = last.as_str()
        ),
    }
}

/// The icon for a group: its kind when every call shares one, else T3's hammer.
pub(crate) fn group_icon(items: &[Item]) -> &'static rune::Icon {
    // A thought between calls doesn't make the group "mixed".
    let tools: Vec<Kind> = items
        .iter()
        .filter_map(kind)
        .filter(|k| *k != Kind::Reasoning)
        .collect();
    if tools.is_empty() {
        return Kind::Reasoning.icon();
    }
    if items
        .iter()
        .filter(|i| kind(i) != Some(Kind::Reasoning))
        .all(crate::tool_sentences::pull_request_icon)
    {
        return &icons::GIT_PR;
    }
    let mut kinds = tools.into_iter();
    match kinds.next() {
        Some(first) if kinds.all(|k| k == first) => first.icon(),
        _ => &icons::HAMMER,
    }
}

/// Whether a visibility setting hides this call. Reasoning, approvals, questions and errors
/// always show (T3 hides only tool calls).
pub(crate) fn hidden(item: &Item, mode: ToolCalls, kinds: &HiddenTools) -> bool {
    let ItemKind::ToolCall { name, .. } = &item.kind else {
        return false;
    };
    if mode == ToolCalls::Zen {
        return true;
    }
    if !hides_kind(name, kinds) {
        return false;
    }
    match mode {
        ToolCalls::ShowAll => false,
        ToolCalls::HideSuccessful => finished(item) && !failed(item),
        ToolCalls::HideAll | ToolCalls::Zen => true,
    }
}

/// Which of the chosen kinds a tool belongs to (T3's item types for Claude's tools).
fn hides_kind(name: &str, kinds: &HiddenTools) -> bool {
    match name.to_ascii_lowercase().as_str() {
        "bash" | "shell" | "terminal" => kinds.commands,
        "edit" | "multiedit" | "write" | "notebookedit" | "patch" => kinds.file_edits,
        "read" | "grep" | "glob" | "ls" | "list" => kinds.reads,
        "webfetch" | "websearch" => kinds.web,
        // Subagents are cards of their own, which T3 hides only in Zen.
        "agent" | "task" | "delegate_task" | "spawn_agent" => false,
        _ => kinds.other,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ochre_core::{ItemId, ThreadId, TurnId};
    use serde_json::json;

    pub(crate) fn tool(name: &str, input: Value, output: Option<&str>, is_error: bool) -> Item {
        Item {
            id: ItemId::new(),
            thread_id: ThreadId::from("t"),
            turn_id: TurnId::from("u"),
            kind: ItemKind::ToolCall {
                call_id: "c".into(),
                name: name.into(),
                input,
                output: output.map(str::to_owned),
                is_error,
            },
            created_at: 0,
        }
    }

    #[test]
    fn a_browser_tool_shows_the_page_it_worked_on() {
        let page = r#"{"value":1,"toolIcon":{"_tag":"website","pageUrl":"https://example.com/a"}}"#;
        let call = tool("mcp__ochre__preview_evaluate", json!({}), Some(page), false);
        assert_eq!(page_url(&call).as_deref(), Some("https://example.com/a"));
        let other = tool("Bash", json!({}), Some(page), false);
        assert_eq!(page_url(&other), None);
        let file = r#"{"toolIcon":{"_tag":"website","pageUrl":"file:///x"}}"#;
        let local = tool("mcp__ochre__preview_act", json!({}), Some(file), false);
        assert_eq!(page_url(&local), None);
    }

    #[test]
    fn pull_request_tools_read_like_t3_rows() {
        let call = |name: &str, input: Value, out: Option<&str>| {
            label(&tool(&format!("mcp__ochre__{name}"), input, out, false))
        };
        let url = json!({ "url": "https://github.com/o/r/pull/12" });
        assert_eq!(
            call("link_pull_request", url.clone(), None),
            "Linking PR #12"
        );
        assert_eq!(call("link_pull_request", url, Some("{}")), "Linked PR #12");
        assert_eq!(
            call("pull_request_read", json!({}), None),
            "Reading a pull request"
        );
        assert_eq!(
            call("pull_request_list", json!({ "query": "bug" }), Some("{}")),
            "Searched pull requests"
        );
        assert_eq!(call("ci_rerun", json!({}), Some("{}")), "Re-ran CI");
        assert_eq!(
            call(
                "pull_request_create",
                json!({}),
                Some(r#"{"created":false}"#)
            ),
            "Found 1 open pull request"
        );
        assert_eq!(
            call("pull_request_merge", json!({ "auto": true }), Some("{}")),
            "Queued 1 pull request to merge"
        );
        assert_eq!(
            call(
                "pull_request_merge",
                json!({}),
                Some(r#"{"state":"merged"}"#)
            ),
            "Merged a pull request"
        );
        let failed = tool("mcp__ochre__pull_request_merge", json!({}), Some("x"), true);
        assert_eq!(label(&failed), "Failed to merge a pull request");
        assert_eq!(
            label(&tool(
                "mcp__other__pull_request_read",
                json!({}),
                None,
                false
            )),
            "Pull request read · other"
        );
        // Ochre's other tools: T3's sentence, or their own words.
        assert_eq!(
            call("thread_read", json!({}), Some("{}")),
            "Read an Ochre thread"
        );
        assert_eq!(call("theme_set", json!({}), None), "Setting the theme");
        assert_eq!(call("usage_read", json!({}), None), "Read usage");
    }

    #[test]
    fn the_live_line_names_the_command_not_a_read_queued_behind_it() {
        let items = vec![
            tool("Bash", json!({"command": "sleep 60"}), None, false),
            tool("Read", json!({"file_path": "shot.png"}), None, false),
        ];
        assert_eq!(
            live_label(live_item(&items).expect("a call")),
            "Running sleep"
        );
        let only_reads = vec![
            tool("Read", json!({"file_path": "a"}), None, false),
            tool("Grep", json!({"pattern": "x"}), None, false),
        ];
        assert_eq!(live_item(&only_reads).expect("a call").id, only_reads[1].id);
        let done = vec![
            tool("Bash", json!({"command": "ls"}), Some(""), false),
            tool("Read", json!({"file_path": "a"}), Some(""), false),
        ];
        assert_eq!(live_item(&done).expect("a call").id, done[1].id);
    }

    #[test]
    fn a_thought_previews_its_latest_finished_heading() {
        for (thought, line) in [
            (
                "**First**\n\nBody.\n\n**Second**\n\nMore.\n\n**Third**\n",
                "Third",
            ),
            ("**First**\r\n\r\nBody.\r\n\r\n**Second**\r\n", "Second"),
            ("**First**\n\n**Note:**", "First"),
            ("**First**\n\n```md\n**Not a heading**\n```\n", "First"),
            (
                "**First**\n\n````\n```\n**Still code**\n````\n\n**Second**\n",
                "Second",
            ),
            ("**First**\n\n```inline```\n\n**Second**\n", "Second"),
            ("Use **bold** here. Then more.", "Use bold here."),
            ("See [Foo](https://example.com/a) now", "See Foo now"),
            (
                "\u{8fd9}\u{662f}\u{3002}\u{7136}\u{540e}",
                "\u{8fd9}\u{662f}\u{3002}",
            ),
        ] {
            assert_eq!(thought_line(thought), line, "{thought:?}");
        }
    }

    #[test]
    fn a_search_says_what_was_searched_and_where() {
        let grep = |input: Value| label(&tool("Grep", input, Some(""), false));
        assert_eq!(
            grep(json!({"pattern": "fn a", "path": "C:\\src\\ui"})),
            "Searched fn a in ui"
        );
        assert_eq!(
            grep(json!({"pattern": "fn a", "glob": "*.rs"})),
            "Searched fn a in *.rs"
        );
        assert_eq!(grep(json!({"pattern": "fn a"})), "Searched fn a");
        assert_eq!(grep(json!({"path": "src/"})), "Searched in src");
    }

    #[test]
    fn summaries_read_like_t3() {
        let items = vec![
            tool("Bash", json!({"command": "cargo test"}), Some("ok"), false),
            tool("Read", json!({"file_path": "src/a.rs"}), Some(""), false),
            tool("Bash", json!({"command": "git status"}), Some(""), false),
        ];
        assert_eq!(summary(&items), "Ran 2 commands and read 1 file");
        let many = vec![
            tool("Grep", json!({"pattern": "x"}), None, false),
            tool("Edit", json!({"file_path": "a"}), None, false),
            tool("Bash", json!({"command": "ls"}), None, false),
            tool("Read", json!({"file_path": "a"}), None, false),
        ];
        assert_eq!(
            summary(&many),
            "Changed 1 file, ran 1 command, and performed 2 other actions"
        );
    }

    #[test]
    fn pull_request_tools_group_like_t3() {
        let call = |name: &str, input: Value, out: Option<&str>| {
            tool(&format!("mcp__ochre__{name}"), input, out, false)
        };
        assert_eq!(
            summary(&[
                call("pull_request_create", json!({}), Some("{}")),
                call("pull_request_create", json!({}), Some("{}")),
                call("ci_logs", json!({}), Some("{}")),
            ]),
            "Opened 2 pull requests and read CI logs 1 time"
        );
        assert_eq!(
            summary(&[
                call("pull_request_merge", json!({}), None),
                call("pull_request_merge", json!({}), None),
            ]),
            "Tried to merge 2 pull requests"
        );
        assert_eq!(
            summary(&[
                call(
                    "pull_request_create",
                    json!({}),
                    Some(r#"{"created":false}"#)
                ),
                call("pull_request_create", json!({}), Some("{}")),
            ]),
            "Opened 1 pull request, found 1 open"
        );
        assert_eq!(
            summary(&[
                call("pull_request_list", json!({ "query": "x" }), Some("{}")),
                call("pull_request_list", json!({ "query": "y" }), Some("{}")),
            ]),
            "Searched pull requests 2 times"
        );
        // Codex's `server.tool` and a bare name take the same clauses; other servers do not.
        let codex = tool("t3-code.read_issue", json!({}), Some("{}"), false);
        let bare = tool("read_issue", json!({}), Some("{}"), false);
        assert_eq!(summary(&[codex, bare]), "Read 2 issues");
        let other = tool("docs.read_issue", json!({}), Some("{}"), false);
        assert_eq!(summary(&[other.clone(), other]), "Used 2 tools");
        let bash = tool("Bash", json!({"command": "ls"}), Some(""), false);
        assert_eq!(
            summary(&[bash, call("pull_request_read", json!({}), Some("{}"))]),
            "Ran 1 command and read 1 pull request"
        );
        assert!(std::ptr::eq(
            group_icon(&[
                call("pull_request_read", json!({}), None),
                call("ci_rerun", json!({}), None)
            ]),
            &icons::GIT_PR
        ));
    }

    #[test]
    fn labels_and_live_labels_name_the_work() {
        let running = tool(
            "Bash",
            json!({"command": "git status --short"}),
            None,
            false,
        );
        assert_eq!(label(&running), "git status --short");
        assert_eq!(live_label(&running), "Running git");
        let read = tool(
            "Read",
            json!({"file_path": "C:\\src\\main.rs"}),
            Some(""),
            false,
        );
        assert_eq!(label(&read), "Read main.rs");
    }

    #[test]
    fn a_shell_wrapper_shows_its_script_and_names_the_program_inside() {
        let wrapped = |command: &str, output: Option<&str>, is_error: bool| {
            tool("Bash", json!({ "command": command }), output, is_error)
        };
        let call = wrapped("bash -lc 'cd app && git status\ngit diff'", None, false);
        assert_eq!(label(&call), "cd app && git status git diff");
        assert_eq!(live_label(&call), "Running git");
        let done = wrapped("zsh -lc 'CI=1 vp test run'", Some(""), false);
        assert_eq!(label(&done), "CI=1 vp test run");
        assert_eq!(live_label(&done), "Ran vp");
        let failed = wrapped("cmd /c \"npm test\"", Some("x"), true);
        assert_eq!(label(&failed), "npm test");
        assert_eq!(live_label(&failed), "Failed npm");
    }

    #[test]
    fn a_command_without_a_program_is_just_a_command() {
        let lookup = |output: Option<&str>, is_error: bool| {
            tool(
                "Bash",
                json!({"command": "command -v git"}),
                output,
                is_error,
            )
        };
        assert_eq!(live_label(&lookup(None, false)), "Running command");
        assert_eq!(live_label(&lookup(Some(""), false)), "Ran command");
        assert_eq!(live_label(&lookup(Some("x"), true)), "Failed command");
        assert_eq!(label(&lookup(None, false)), "command -v git");
    }

    #[test]
    fn imported_t3_calls_classify_by_their_kind() {
        let command = tool("command", json!("cargo build"), Some(""), false);
        assert_eq!(kind(&command), Some(Kind::Command));
        assert_eq!(label(&command), "cargo build");
        let change = tool("file_change", json!(r"C:\src\lib.rs"), Some(""), false);
        assert_eq!(label(&change), "Edited lib.rs");
        assert_eq!(
            summary(&[command, change]),
            "Ran 1 command and changed 1 file"
        );
    }

    #[test]
    fn visibility_modes_hide_what_t3_hides() {
        let ok = tool("Bash", json!({}), Some("fine"), false);
        let bad = tool("Bash", json!({}), Some("boom"), true);
        let running = tool("Bash", json!({}), None, false);
        assert!(hidden(
            &ok,
            ToolCalls::HideSuccessful,
            &HiddenTools::default()
        ));
        assert!(!hidden(
            &bad,
            ToolCalls::HideSuccessful,
            &HiddenTools::default()
        ));
        assert!(!hidden(
            &running,
            ToolCalls::HideSuccessful,
            &HiddenTools::default()
        ));
        assert!(hidden(&bad, ToolCalls::HideAll, &HiddenTools::default()));
        assert!(!hidden(&ok, ToolCalls::ShowAll, &HiddenTools::default()));
        let only_edits = HiddenTools {
            commands: false,
            ..Default::default()
        };
        let mut bash = ok.clone();
        if let ItemKind::ToolCall { name, .. } = &mut bash.kind {
            *name = "Bash".into();
        }
        assert!(
            !hidden(&bash, ToolCalls::HideAll, &only_edits),
            "commands chosen to show"
        );
    }
}
