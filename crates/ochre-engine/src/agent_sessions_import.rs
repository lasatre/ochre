//! Bringing a project's recent Claude Code and Codex sessions in as threads (T3's
//! `AgentSessionImporter.ts` and the Claude parts of `AgentSessionScanner.ts`; Codex's are in
//! [`crate::agent_sessions_codex`]).
//!
//! A session becomes a thread that goes on in the same conversation: the thread keeps the session
//! id, and Claude resumes it with `--resume` (the provider carries the transcript into the
//! thread's folder when that differs), Codex with `thread/resume`. The thread's history is the transcript's user
//! and assistant text: the first user message plus the latest 200 messages.

use std::collections::{HashSet, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::Path;

use ochre_core::{
    Command, CommandError, Item, ItemId, ItemKind, Millis, PermissionMode, ProjectId, ProviderKind,
    Shelf, Thread, ThreadId, Turn, TurnId, TurnStatus, WorktreeRef,
};
use serde::Deserialize;

use crate::agent_sessions::{
    DirectoryProject, ScanEnv, Transcript, candidate_directory, collect, comparable,
    directory_identity, newest_first, path_string, resolve_directory_project, resolve_path,
};
use crate::{Ochre, OchreError};

const RECENT_THREAD_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_IMPORT_TRANSCRIPTS: usize = 100;
pub(crate) const MAX_IMPORTED_MESSAGES: usize = 200;
pub(crate) const MAX_IMPORT_HISTORY_BYTES: u64 = 32 * 1024 * 1024;
const MAX_IMPORT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Claude Code's name for the model of its own local errors, such as "Invalid API key".
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// How far a transcript's file time may run past its last message before it counts as changed.
const CHANGE_SLACK_MS: Millis = 5_000;

pub use ochre_wire::agent_sessions::AgentSessionImport;

// -- records ---------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    cwd: Option<String>,
    session_id: Option<String>,
    ai_title: Option<String>,
    custom_title: Option<String>,
    is_sidechain: Option<bool>,
    is_meta: Option<bool>,
    is_compact_summary: Option<bool>,
    message: Option<Message>,
    attachment: Option<Attachment>,
    payload: Option<Payload>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attachment {
    #[serde(rename = "type")]
    kind: Option<String>,
    prompt: Option<Content>,
    command_mode: Option<String>,
    is_meta: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Payload {
    cwd: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Message {
    #[serde(rename = "role")]
    _role: Option<String>,
    content: Option<Content>,
    model: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum Content {
    Text(String),
    Blocks(Vec<Block>),
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Block {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub text: Option<String>,
}

fn is_hidden(r: &Record) -> bool {
    r.is_sidechain == Some(true)
        || r.is_meta == Some(true)
        || r.is_compact_summary == Some(true)
        // Claude flags a message another agent sent mid-turn on the attachment, not the record.
        || r.attachment.as_ref().and_then(|a| a.is_meta) == Some(true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    User,
    Assistant,
}

/// Who a record's text is from. Claude Code saves a prompt sent during a turn as a queued
/// command, not as a user turn.
fn role(r: &Record) -> Option<Role> {
    match r.kind.as_deref()? {
        "user" => Some(Role::User),
        "assistant" => Some(Role::Assistant),
        "attachment" => r
            .attachment
            .as_ref()
            .filter(|a| {
                a.kind.as_deref() == Some("queued_command")
                    && a.command_mode.as_deref() == Some("prompt")
            })
            .map(|_| Role::User),
        _ => None,
    }
}

fn trim_blank_lines(text: &str) -> String {
    let lead = &text[..text.len() - text.trim_start().len()];
    let rest = match lead.rfind('\n') {
        Some(i) => &text[i + 1..],
        None => text,
    };
    rest.trim_end().to_owned()
}

pub(crate) fn extract_text(content: Option<&Content>) -> String {
    match content {
        None => String::new(),
        Some(Content::Text(s)) => trim_blank_lines(s),
        Some(Content::Blocks(blocks)) => blocks
            .iter()
            .filter(|b| {
                matches!(
                    b.kind.as_deref(),
                    Some("text" | "input_text" | "output_text")
                )
            })
            .map(|b| trim_blank_lines(b.text.as_deref().unwrap_or("")))
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// Where the run of `<tag>…</tag>` blocks (each with the whitespace after it) at the start of
/// `text` ends.
fn leading_blocks_end(text: &str, tags: &[&str]) -> usize {
    let mut end = 0;
    loop {
        let block = leading_block_end(&text[end..], tags);
        if block == 0 {
            return end;
        }
        let stop = end + block;
        end = stop + (text[stop..].len() - text[stop..].trim_start().len());
    }
}

/// Where the one `<tag>…</tag>` block at the start of `text` ends; 0 when there is none.
fn leading_block_end(text: &str, tags: &[&str]) -> usize {
    let Some(tag) = tags.iter().find(|t| text.starts_with(&format!("<{t}>"))) else {
        return 0;
    };
    let open = tag.len() + 2;
    let close = format!("</{tag}>");
    text[open..]
        .find(&close)
        .map_or(0, |at| open + at + close.len())
}

const UI_OUTPUT_TAGS: [&str; 5] = [
    "local-command-stdout",
    "local-command-stderr",
    "local-command-caveat",
    "bash-stdout",
    "bash-stderr",
];
const COMMAND_TAGS: [&str; 3] = ["command-name", "command-message", "command-args"];

/// Shell payloads can print closing tags verbatim, so a complete envelope is judged by its
/// outer tags.
fn is_shell_output(text: &str) -> bool {
    if text.starts_with("<bash-stderr>") {
        return text.ends_with("</bash-stderr>");
    }
    if !text.starts_with("<bash-stdout>") {
        return false;
    }
    text.ends_with("</bash-stdout>")
        || (text.ends_with("</bash-stderr>")
            && text.match_indices("</bash-stdout>").any(|(i, m)| {
                text[i + m.len()..]
                    .trim_start()
                    .starts_with("<bash-stderr>")
            }))
}

/// The text of the first `<tag>…</tag>`; with `no_lt`, one holding no `<` (`[^<]*`).
fn tag_text<'a>(text: &'a str, tag: &str, no_lt: bool) -> Option<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut from = 0;
    while let Some(at) = text[from..].find(&open) {
        let start = from + at + open.len();
        let end = start + text[start..].find(&close)?;
        let content = &text[start..end];
        if !no_lt || !content.contains('<') {
            return Some(content);
        }
        from = start;
    }
    None
}

/// A slash command as typed, and the part of it that may name the thread (its arguments).
fn claude_command(text: &str) -> Option<(String, String)> {
    if !(text.starts_with("<command-name>") || text.starts_with("<command-message>")) {
        return None;
    }
    if leading_blocks_end(text, &COMMAND_TAGS) != text.len() {
        return None;
    }
    let name = tag_text(text, "command-name", true)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map_or_else(
            || {
                format!(
                    "/{}",
                    tag_text(text, "command-message", true).map_or("", str::trim)
                )
            },
            str::to_owned,
        );
    let args = tag_text(text, "command-args", false).map_or("", str::trim);
    let shown = if args.is_empty() {
        name
    } else {
        format!("{name} {args}")
    };
    Some((shown, args.to_owned()))
}

/// What a Claude user turn shows the user typed, and the part of it that may name the thread.
/// Claude Code records its own UI as user turns: slash commands, `!` shell runs and their
/// output, task notifications.
fn claude_user_text(text: &str) -> (String, String) {
    let output_end = leading_blocks_end(text, &UI_OUTPUT_TAGS);
    if output_end == text.len()
        || text.starts_with("<task-notification>")
        || is_shell_output(text)
        || text == "[Request interrupted by user]"
        || text == "[Request interrupted by user for tool use]"
    {
        return (String::new(), String::new());
    }
    if let Some(input) = text
        .strip_prefix("<bash-input>")
        .and_then(|t| t.strip_suffix("</bash-input>"))
    {
        return (format!("!{input}"), String::new());
    }
    claude_command(text).unwrap_or_else(|| {
        let skip = if output_end > 0 {
            output_end
        } else {
            leading_blocks_end(text, &COMMAND_TAGS)
        };
        (text.to_owned(), text[skip..].to_owned())
    })
}

fn visible(r: &Record) -> (String, String) {
    let text = extract_text(match &r.attachment {
        Some(a) if r.kind.as_deref() == Some("attachment") => a.prompt.as_ref(),
        _ => r.message.as_ref().and_then(|m| m.content.as_ref()),
    });
    if role(r) == Some(Role::User) {
        claude_user_text(&text)
    } else {
        (text.clone(), text)
    }
}

/// Saved titles can be the raw markup of a user turn, such as the command that opened the
/// session.
fn claude_title(title: Option<&str>) -> Option<String> {
    let trimmed = title?.trim();
    (!trimmed.is_empty() && claude_user_text(trimmed).0 == trimmed).then(|| trimmed.to_owned())
}

/// Agent-started sessions wrap the prompt in a `<wake reason=… current-time=…>` envelope;
/// they are titled after the prompt inside it.
fn strip_wake(text: &str) -> String {
    let Some(rest) = text.trim_start().strip_prefix("<wake") else {
        return text.to_owned();
    };
    let body = match rest.chars().next() {
        Some('>') => &rest[1..],
        Some(c) if c.is_whitespace() => match rest.find('>') {
            Some(gt) => &rest[gt + 1..],
            None => return text.to_owned(),
        },
        _ => return text.to_owned(),
    };
    match body.find("</wake>") {
        Some(i) => format!("{}{}", &body[..i], &body[i + "</wake>".len()..]),
        None => body.to_owned(),
    }
}

/// Where the request starts after what Claude recorded ahead of it: injected reminders, the IDE's
/// open file or selection, and Claude Desktop's project. Imported messages keep these, since a
/// user can quote one too.
fn title_preamble_end(text: &str) -> usize {
    let mut end = 0;
    loop {
        let rest = text[end..].trim_start();
        let start = text.len() - rest.len();
        let tags = ["system-reminder", "ide_opened_file", "ide_selection"];
        let block = leading_block_end(rest, &tags);
        if block > 0 {
            end = start + block;
            continue;
        }
        let project = rest.strip_prefix("<project id=\"chan_").and_then(|r| {
            let (id, body) = r.split_once("\" type=\"project\">")?;
            (!id.is_empty() && !id.contains(|c: char| c == '"' || c.is_whitespace()))
                .then_some(body)
        });
        let Some(body) = project else {
            return end;
        };
        end = body.find("</project>").map_or(text.len(), |at| {
            text.len() - body.len() + at + "</project>".len()
        });
    }
}

fn derive_title(text: &str) -> Option<String> {
    request_title(&text[title_preamble_end(text)..])
}

/// The first line of a request, at most 100 characters.
pub(crate) fn request_title(request: &str) -> Option<String> {
    let request = strip_wake(request);
    let line = request.trim().split('\n').next().unwrap_or("");
    let mut units = 0;
    let mut cut = line.len();
    for (i, c) in line.char_indices() {
        units += c.len_utf16();
        if units > 100 {
            cut = i;
            break;
        }
    }
    let title = line[..cut].trim();
    (!title.is_empty()).then(|| title.to_owned())
}

// -- reading a transcript --------------------------------------------------------------------

/// Claude repeats session fields on records that need not be retained.
#[derive(Clone, Debug, Default)]
struct Fields {
    session_id: Option<String>,
    title: Option<String>,
    custom_title: Option<String>,
    model: Option<String>,
}

fn fold(fields: &mut Fields, r: &Record) {
    if is_hidden(r) {
        return;
    }
    if let Some(id) = r
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        fields.session_id = Some(id.to_owned());
    }
    if let Some(t) = claude_title(r.ai_title.as_deref()) {
        fields.title = Some(t);
    }
    // An empty rename clears the title.
    if let Some(custom) = &r.custom_title {
        fields.custom_title = claude_title(Some(custom));
    }
    let model = r
        .message
        .as_ref()
        .and_then(|m| m.model.as_deref())
        .map(str::trim);
    if let Some(model) = model.filter(|m| !m.is_empty() && *m != SYNTHETIC_MODEL) {
        fields.model = Some(model.to_owned());
    }
}

/// Only the first user message and the latest messages are kept; the rest count as dropped.
#[derive(Default)]
struct HistoryWindow {
    recent: VecDeque<(u64, Record, usize)>,
    first_user: Option<(u64, Record)>,
    next: u64,
    dropped: usize,
}

impl HistoryWindow {
    /// Takes a record worth keeping; returns the bytes it let go of.
    fn push(&mut self, record: Record, bytes: usize) -> usize {
        let seq = self.next;
        self.next += 1;
        if self.first_user.is_none() && role(&record) == Some(Role::User) {
            self.first_user = Some((seq, record.clone()));
        }
        self.recent.push_back((seq, record, bytes));
        if self.recent.len() <= MAX_IMPORTED_MESSAGES {
            return 0;
        }
        let Some((evicted, _, bytes)) = self.recent.pop_front() else {
            return 0;
        };
        if self.first_user.as_ref().is_some_and(|(s, _)| *s == evicted) {
            return 0;
        }
        self.dropped += 1;
        bytes
    }

    fn records(self) -> (Vec<Record>, usize) {
        let held_first = self
            .first_user
            .as_ref()
            .is_some_and(|(s, _)| self.recent.iter().any(|(q, ..)| q == s));
        let mut out: Vec<Record> = vec![];
        if let (Some((_, first)), false) = (self.first_user, held_first) {
            out.push(first);
        }
        out.extend(self.recent.into_iter().map(|(_, r, _)| r));
        (out, self.dropped)
    }
}

struct Snapshot {
    cwd: Option<String>,
    fields: Fields,
    records: Vec<Record>,
    dropped: usize,
}

pub(crate) fn same_file(t: &Transcript) -> bool {
    std::fs::metadata(&t.path).is_ok_and(|m| {
        m.len() == t.size
            && m.modified()
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .is_some_and(|d| d.as_millis() as i64 == t.mtime_ms)
    })
}

/// The whole transcript through the history window; `None` when it changed under the read, is
/// unreadable, or its kept history outgrows the memory budget.
fn read_transcript(t: &Transcript) -> Option<Snapshot> {
    if !same_file(t) {
        return None;
    }
    let mut reader = BufReader::with_capacity(32 * 1024, std::fs::File::open(&t.path).ok()?);
    let mut window = HistoryWindow::default();
    let (mut cwd, mut fields) = (None, Fields::default());
    let mut history_bytes = 0_u64;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).ok()? == 0 {
            break;
        }
        let Ok(record) = serde_json::from_slice::<Record>(&line) else {
            continue;
        };
        if cwd.is_none() {
            cwd = record
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .or_else(|| {
                    record
                        .payload
                        .as_ref()
                        .and_then(|p| p.cwd.as_deref())
                        .map(str::trim)
                        .filter(|c| !c.is_empty())
                })
                .map(str::to_owned);
        }
        fold(&mut fields, &record);
        let kept = !is_hidden(&record) && role(&record).is_some() && !visible(&record).0.is_empty();
        if kept {
            history_bytes += line.len() as u64;
            history_bytes -= window.push(record, line.len()) as u64;
            if history_bytes > MAX_IMPORT_HISTORY_BYTES {
                return None;
            }
        }
    }
    if !same_file(t) {
        return None;
    }
    let (records, dropped) = window.records();
    Some(Snapshot {
        cwd,
        fields,
        records,
        dropped,
    })
}

// -- parsing ---------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionMessage {
    pub assistant: bool,
    pub text: String,
    pub at: Millis,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionThread {
    pub provider: ProviderKind,
    pub session_id: String,
    pub title: String,
    pub model: Option<String>,
    pub created_ms: Millis,
    pub updated_ms: Millis,
    pub messages: Vec<SessionMessage>,
    pub omitted: usize,
}

pub(crate) enum Parsed {
    /// Nothing to import: no messages at all.
    Empty,
    /// Messages, but not a conversation: bare commands, or only Claude Code's own errors.
    Unusable,
    Thread(SessionThread),
}

pub(crate) fn timestamp_ms(value: Option<&str>, fallback: Millis) -> Millis {
    value
        .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
        .map_or(fallback, |d| d.timestamp_millis())
}

fn parse_session(snapshot: &Snapshot, fallback_session: &str, mtime_ms: Millis) -> Parsed {
    let fields = &snapshot.fields;
    let session_id = fields
        .session_id
        .clone()
        .unwrap_or_else(|| fallback_session.to_owned());
    let mut derived: Option<String> = None;
    // Names a session whose only request was a bare command, such as `/review`.
    let mut bare_command: Option<String> = None;
    let (mut has_assistant, mut synthetic_reply, mut model_reply) = (false, false, false);
    let mut conversation = 0_usize;
    let mut messages: VecDeque<SessionMessage> = VecDeque::new();
    let mut first_user: Option<SessionMessage> = None;
    for record in &snapshot.records {
        if is_hidden(record) {
            continue;
        }
        let Some(role) = role(record) else {
            continue;
        };
        let assistant = role == Role::Assistant;
        let (text, title_text) = visible(record);
        if text.is_empty() {
            continue;
        }
        if assistant {
            let synthetic = record
                .message
                .as_ref()
                .and_then(|m| m.model.as_deref())
                .is_some_and(|m| m.trim() == SYNTHETIC_MODEL);
            if synthetic {
                synthetic_reply = true;
            } else {
                model_reply = true;
            }
        }
        let message = SessionMessage {
            assistant,
            text,
            at: timestamp_ms(record.timestamp.as_deref(), mtime_ms),
        };
        if first_user.is_none() && !assistant {
            first_user = Some(message.clone());
        }
        if derived.is_none() && !assistant {
            derived = derive_title(&title_text);
            if bare_command.is_none() {
                bare_command = derive_title(&message.text);
            }
        }
        has_assistant |= assistant;
        conversation += 1;
        messages.push_back(message);
        if messages.len() > MAX_IMPORTED_MESSAGES {
            messages.pop_front();
        }
    }
    if messages.is_empty() && snapshot.dropped == 0 {
        return Parsed::Empty;
    }
    let Some(first_user) = first_user else {
        return Parsed::Unusable;
    };
    if session_id.trim().is_empty()
        || (derived.is_none() && !has_assistant)
        || (snapshot.dropped == 0 && synthetic_reply && !model_reply)
    {
        return Parsed::Unusable;
    }
    let first_kept = messages.front() == Some(&first_user);
    let retained: Vec<SessionMessage> = if first_kept {
        messages.into_iter().collect()
    } else {
        let tail = messages.len().saturating_sub(MAX_IMPORTED_MESSAGES - 1);
        std::iter::once(first_user)
            .chain(messages.into_iter().skip(tail))
            .collect()
    };
    Parsed::Thread(SessionThread {
        provider: ProviderKind::ClaudeCode,
        title: fields
            .custom_title
            .clone()
            .or_else(|| fields.title.clone())
            .or(derived)
            .or(bare_command)
            .unwrap_or_else(|| "Imported thread".to_owned()),
        model: fields.model.clone(),
        created_ms: retained.first().map_or(mtime_ms, |m| m.at),
        updated_ms: mtime_ms,
        omitted: (conversation + snapshot.dropped).saturating_sub(retained.len()),
        messages: retained,
        session_id,
    })
}

// -- which transcripts belong to a project -----------------------------------------------------

/// What the caller knows of a session: not imported, imported, or imported with a transcript
/// that may have grown since (the thread still holds only imported history).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Known {
    No,
    Yes,
    Stale,
}

#[derive(Debug)]
pub(crate) enum Outcome {
    Importable {
        thread: SessionThread,
        /// The root's linked worktree the session ran in, with its branch.
        worktree: Option<(String, Option<String>)>,
    },
    AlreadyImported,
    /// A session imported before whose transcript has changed since.
    Changed {
        thread: SessionThread,
    },
    /// A second transcript of a session already met in this run.
    Duplicate,
    Skipped,
}

fn branch_of(git_dir: &Path, directory: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let branch = head
        .trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_owned)?;
    if branch != ".invalid" {
        return Some(branch);
    }
    // Reftable repositories keep this placeholder in HEAD, so only Git knows the branch.
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["symbolic-ref", "--quiet", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .strip_prefix("refs/heads/")
        .map(str::to_owned)
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Folders resolved to their projects once each.
struct Projects<'a> {
    env: &'a ScanEnv,
    cache: std::collections::HashMap<std::path::PathBuf, Option<DirectoryProject>>,
}

impl Projects<'_> {
    fn get(&mut self, dir: &Path) -> Option<DirectoryProject> {
        self.cache
            .entry(dir.to_path_buf())
            .or_insert_with(|| resolve_directory_project(self.env, dir))
            .clone()
    }

    fn belongs_to(&mut self, dir: &Path, root_identity: &str) -> bool {
        directory_identity(dir) == root_identity
            || self.get(dir).is_some_and(|p| p.key == root_identity)
    }
}

/// T3's `recentThreads`: the root's sessions from the last 30 days, newest first, read within
/// T3's limits. `known` says whether a session was imported before, given the transcript's
/// modification time.
pub(crate) fn recent_threads(
    env: &ScanEnv,
    root: &str,
    known: &dyn Fn(ProviderKind, &str, Millis) -> Known,
) -> Vec<Outcome> {
    let Some(root) = resolve_path(Path::new(root.trim())) else {
        return vec![];
    };
    if !env.project_directory(&root) {
        return vec![];
    }
    let root_identity = directory_identity(&root);
    let now = env.now_ms;
    let cutoff = now - RECENT_THREAD_WINDOW_MS;
    let collected = collect(env);
    let mut projects = Projects {
        env,
        cache: Default::default(),
    };

    let mut eligible: Vec<Transcript> = vec![];
    for candidate in &collected.candidates {
        let Some(dir) = candidate_directory(env, &candidate.cwd) else {
            continue;
        };
        if !projects.belongs_to(&dir, &root_identity) {
            continue;
        }
        eligible.extend(
            candidate
                .transcripts
                .iter()
                .filter(|t| t.mtime_ms >= cutoff && t.mtime_ms <= now)
                .cloned(),
        );
    }
    eligible.sort_by(newest_first);
    let mut codex = env.codex_home.as_deref().map(|home| {
        let rollouts = collected
            .candidates
            .iter()
            .filter(|c| c.source == ProviderKind::Codex)
            .flat_map(|c| c.transcripts.iter().map(|t| t.path.as_path()));
        crate::agent_sessions_codex::Home::new(home, rollouts)
    });

    let mut met: HashSet<(ProviderKind, String)> = HashSet::new();
    let mut transcripts_left = MAX_IMPORT_TRANSCRIPTS;
    let mut bytes_left = MAX_IMPORT_BYTES;
    let mut out = vec![];
    for transcript in eligible {
        // The file name says the session, so one already imported costs no read.
        let source = transcript.source;
        let by_name = match source {
            ProviderKind::Codex => crate::agent_sessions_codex::thread_id_of(&transcript.path)
                .unwrap_or_else(|| file_stem(&transcript.path)),
            _ => file_stem(&transcript.path),
        };
        // A rewind leaves the older rollouts of a session on disk.
        if source == ProviderKind::Codex && met.contains(&(source, by_name.clone())) {
            continue;
        }
        if known(source, &by_name, transcript.mtime_ms) == Known::Yes {
            if met.insert((source, by_name)) {
                out.push(Outcome::AlreadyImported);
            }
            continue;
        }
        if transcripts_left == 0 || bytes_left == 0 || transcript.size > bytes_left {
            out.push(Outcome::Skipped);
            continue;
        }
        let read = match (source, &mut codex) {
            (ProviderKind::Codex, Some(home)) => home
                .read(&transcript, &mut bytes_left)
                .map(|s| (s.cwd, s.parsed)),
            _ => {
                bytes_left -= transcript.size;
                read_transcript(&transcript).map(|s| {
                    let parsed = parse_session(&s, &by_name, transcript.mtime_ms);
                    (s.cwd, parsed)
                })
            }
        };
        let Some((cwd, parsed)) = read else {
            out.push(Outcome::Skipped);
            continue;
        };
        let Some(dir) = cwd
            .map(|c| env.session_cwd(&transcript, c))
            .and_then(|c: String| candidate_directory(env, &c))
            .filter(|d| projects.belongs_to(d, &root_identity))
        else {
            out.push(Outcome::Skipped);
            continue;
        };
        let worktree = if directory_identity(&dir) == root_identity {
            None
        } else {
            projects
                .get(&dir)
                .and_then(|p| p.worktree_git_dir)
                .map(|git_dir| (path_string(&dir), branch_of(&git_dir, &dir)))
        };
        match parsed {
            Parsed::Empty => {}
            Parsed::Unusable => out.push(Outcome::Skipped),
            Parsed::Thread(thread) => {
                // Unusable transcripts still cost bytes, but a slot spent on one would block
                // older sessions on every retry: they are never recorded as imported.
                transcripts_left -= 1;
                if !met.insert((source, thread.session_id.clone())) {
                    out.push(Outcome::Duplicate);
                } else {
                    match known(source, &thread.session_id, transcript.mtime_ms) {
                        Known::Yes => out.push(Outcome::AlreadyImported),
                        Known::Stale => out.push(Outcome::Changed { thread }),
                        Known::No => out.push(Outcome::Importable { thread, worktree }),
                    }
                }
            }
        }
    }
    out
}

// -- the facade --------------------------------------------------------------------------------

/// The same thread id for the same session, every time.
pub(crate) fn imported_thread_id(provider: ProviderKind, session: &str) -> ThreadId {
    let agent = match provider {
        ProviderKind::Codex => "codex",
        _ => "claude-code",
    };
    let h = crate::acp_registry::sha256_hex(format!("{agent}\0{session}").as_bytes());
    ThreadId::from(
        format!(
            "{}-{}-{}-{}-{}",
            &h[0..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        )
        .as_str(),
    )
}

/// A UUID of version 1 to 8, the shape of a Claude session id; anything else cannot resume.
fn is_resumable_session_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    parts.len() == 5
        && parts
            .iter()
            .zip(lens)
            .all(|(p, n)| p.len() == n && p.chars().all(|c| c.is_ascii_hexdigit()))
        && matches!(parts[2].as_bytes()[0], b'1'..=b'8')
        && matches!(
            parts[3].as_bytes()[0],
            b'8' | b'9' | b'a' | b'b' | b'A' | b'B'
        )
}

/// T3's wording for the history an import left out.
fn omitted_notice(omitted: usize) -> String {
    format!(
        "{omitted} earlier {} not imported. This thread keeps the first user message and the most recent history. The original session transcript is unchanged.",
        if omitted == 1 {
            "message was"
        } else {
            "messages were"
        }
    )
}

/// The thread, its turns and items for one session: a turn per user message, with the
/// assistant's text after it.
fn history_of(
    session: &SessionThread,
    project: &ProjectId,
    model: Option<String>,
    worktree: Option<WorktreeRef>,
) -> (Thread, Vec<Turn>, Vec<Item>) {
    let thread_id = imported_thread_id(session.provider, &session.session_id);
    let (mut turns, mut items): (Vec<Turn>, Vec<Item>) = (vec![], vec![]);
    let mut at = session.created_ms;
    let mut current: Option<usize> = None;
    for message in &session.messages {
        // Items keep the transcript's order even where its clock steps back.
        at = at.max(message.at);
        let index = match current {
            Some(i) if message.assistant => i,
            _ => {
                turns.push(Turn {
                    id: TurnId::new(),
                    thread_id: thread_id.clone(),
                    status: TurnStatus::Completed,
                    created_at: at,
                    started_at: Some(at),
                    ended_at: Some(at),
                    checkpoint_before: None,
                    checkpoint_after: None,
                    cancelled_steers: Vec::new(),
                    provider_cursor: None,
                    output: Default::default(),
                    continuation: false,
                    waiting: false,
                    held: false,
                    queue_order: None,
                    idle_compaction: None,
                    scheduled_task_id: None,
                    notification: None,
                    provider: None,
                    provider_instance: None,
                    selection: None,
                    folder_checkpoints: Default::default(),
                    checkpoint_root: None,
                });
                turns.len() - 1
            }
        };
        current = Some(index);
        turns[index].ended_at = Some(at);
        items.push(Item {
            id: ItemId::new(),
            thread_id: thread_id.clone(),
            turn_id: turns[index].id.clone(),
            kind: if message.assistant {
                ItemKind::AssistantText {
                    text: message.text.clone(),
                }
            } else {
                ItemKind::UserMessage {
                    text: message.text.clone(),
                }
            },
            created_at: at,
        });
        // T3's `history-truncated` notice, where the gap is: after the first user message.
        if session.omitted > 0 && items.len() == 1 {
            items.push(Item {
                id: ItemId::new(),
                thread_id: thread_id.clone(),
                turn_id: turns[index].id.clone(),
                kind: ItemKind::Notice {
                    title: "History trimmed".into(),
                    message: omitted_notice(session.omitted),
                },
                created_at: at,
            });
        }
    }
    let thread = Thread {
        id: thread_id,
        project_id: project.clone(),
        title: session.title.clone(),
        provider: session.provider,
        provider_instance: None,
        model,
        model_options: Default::default(),
        permission_mode: PermissionMode::FullAccess,
        provider_session_id: Some(session.session_id.clone()),
        provider_resume_at: None,
        provider_fork: false,
        parked_sessions: Vec::new(),
        context_boundary: None,
        recover_context: false,
        pending_context: None,
        forked_from: None,
        track: Default::default(),
        worktree,
        context: None,
        usage_limit: None,
        goal: None,
        // Imported history is settled until it is used again.
        shelf: Shelf {
            settled_at: Some(session.updated_ms),
            ..Default::default()
        },
        tool_overrides: Default::default(),
        delegated_from: None,
        provider_subagent: None,
        side_chat: None,
        workflow: None,
        pull_requests: Vec::new(),
        issues: Vec::new(),
        group: None,
        archived: false,
        created_at: session.created_ms,
        updated_at: session.updated_ms,
    };
    (thread, turns, items)
}

impl Ochre {
    /// T3's `agentSessions.import`: brings the project's Claude Code and Codex sessions of the
    /// last 30 days in as threads that continue those sessions (up to 100 per call, 200 messages
    /// each). Sessions imported before, or that a thread here runs, are not imported again; a
    /// deleted thread comes back.
    /// `expected_root` is the folder the scan showed: an import after the project moved says
    /// so instead of reading another folder's history. Never writes to the agents' files.
    pub async fn agent_sessions_import(
        &self,
        project_id: &ProjectId,
        expected_root: Option<&str>,
    ) -> Result<AgentSessionImport, OchreError> {
        let project = self
            .read(|s| s.projects.get(project_id).cloned())
            .ok_or_else(|| {
                CommandError::NotFound(format!("Project '{project_id}' does not exist."))
            })?;
        if expected_root.is_some_and(|expected| comparable(expected) != comparable(&project.root)) {
            return Err(CommandError::Conflict(format!(
                "Project '{project_id}' changed directories. Scan for projects again before importing history."
            ))
            .into());
        }
        let env = self.scan_env();
        // Threads that hold only imported history, with when their history ended: a transcript
        // that grew past that has new messages to take in.
        let existing: std::collections::HashMap<ThreadId, Option<Millis>> = self.read(|s| {
            s.threads
                .values()
                .map(|t| {
                    let untouched = t
                        .provider_session_id
                        .as_deref()
                        .is_some_and(|session| imported_thread_id(t.provider, session) == t.id)
                        && ochre_core::merge::is_untouched_import(s, &t.id);
                    (t.id.clone(), untouched.then_some(t.updated_at))
                })
                .collect()
        });
        // Ochre's own conversations are in the agents' folders too.
        let own: HashSet<(ProviderKind, String)> = self.read(|s| {
            s.threads
                .values()
                .flat_map(|t| {
                    let parked = t
                        .parked_sessions
                        .iter()
                        .filter_map(|p| Some((p.provider, p.session_id.clone()?)));
                    t.provider_session_id
                        .clone()
                        .map(|id| (t.provider, id))
                        .into_iter()
                        .chain(parked)
                })
                .collect()
        });
        let root = project.root.clone();
        let outcomes = tokio::task::spawn_blocking(move || {
            recent_threads(&env, &root, &|provider, session, mtime| {
                match existing.get(&imported_thread_id(provider, session)) {
                    None if own.contains(&(provider, session.to_owned())) => Known::Yes,
                    None => Known::No,
                    // The file's time runs a little past its last message's.
                    Some(Some(ended)) if mtime > ended + CHANGE_SLACK_MS => Known::Stale,
                    Some(_) => Known::Yes,
                }
            })
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;

        let catalog: Vec<(ProviderKind, String)> = [ProviderKind::ClaudeCode, ProviderKind::Codex]
            .into_iter()
            .filter(|p| *p == ProviderKind::ClaudeCode || self.settings().provider(*p).enabled)
            .flat_map(|p| {
                let models = self.models_for(p, None);
                models.into_iter().map(move |m| (p, m.slug))
            })
            .collect();
        let base_ref = ochre_git::default_base(Path::new(&project.root)).unwrap_or_default();
        let mut skipped_count = 0;
        let (mut threads, mut turns, mut items) = (vec![], vec![], vec![]);
        for outcome in outcomes {
            match outcome {
                Outcome::Skipped => skipped_count += 1,
                Outcome::AlreadyImported | Outcome::Duplicate => {}
                Outcome::Changed { thread } => {
                    // Only a thread nobody continued takes the new messages in; a changed
                    // transcript that says the same leaves it alone.
                    let id = imported_thread_id(thread.provider, &thread.session_id);
                    let (_, turns, items) = history_of(&thread, project_id, None, None);
                    let messages = |items: &[Item]| -> Vec<(bool, String)> {
                        items
                            .iter()
                            .filter_map(|i| match &i.kind {
                                ItemKind::UserMessage { text } => Some((false, text.clone())),
                                ItemKind::AssistantText { text } => Some((true, text.clone())),
                                _ => None,
                            })
                            .collect()
                    };
                    let current = self.read(|s| {
                        let mut kept: Vec<&Item> = s.items_of(&id).collect();
                        kept.sort_by_key(|i| i.created_at);
                        messages(&kept.into_iter().cloned().collect::<Vec<_>>())
                    });
                    if current == messages(&items) {
                        continue;
                    }
                    let _ = self
                        .dispatch(Command::ReplaceImportedHistory {
                            thread_id: id,
                            turns,
                            items,
                            updated_at: thread.updated_ms,
                        })
                        .await;
                }
                Outcome::Importable { thread, worktree } => {
                    if thread.provider == ProviderKind::ClaudeCode
                        && !is_resumable_session_id(&thread.session_id)
                    {
                        skipped_count += 1;
                        continue;
                    }
                    let model = thread.model.clone().filter(|m| {
                        catalog
                            .iter()
                            .any(|(p, slug)| *p == thread.provider && slug == m)
                    });
                    let worktree = worktree.map(|(path, branch)| WorktreeRef {
                        path,
                        branch: branch.unwrap_or_default(),
                        base_ref: base_ref.clone(),
                        task_folder: Default::default(),
                    });
                    let (t, tu, it) = history_of(&thread, project_id, model, worktree);
                    threads.push(t);
                    turns.extend(tu);
                    items.extend(it);
                }
            }
        }
        if threads.is_empty() {
            return Ok(AgentSessionImport {
                imported_count: 0,
                skipped_count,
            });
        }
        let ids: Vec<ThreadId> = threads.iter().map(|t| t.id.clone()).collect();
        self.dispatch(Command::ImportHistory {
            projects: vec![project],
            threads,
            turns,
            items,
        })
        .await?;
        let imported_count =
            self.read(|s| ids.iter().filter(|id| s.threads.contains_key(id)).count());
        Ok(AgentSessionImport {
            imported_count,
            skipped_count,
        })
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use crate::agent_sessions::tests::{Fixture, fixture};
    use serde_json::{Value, json};

    const SESSION: &str = "0b1f8c3e-5d2a-4e7b-9c4d-1a2b3c4d5e6f";

    fn user(text: &str, at: &str) -> Value {
        json!({ "type": "user", "timestamp": at, "message": { "role": "user", "content": text } })
    }

    fn assistant(text: &str, at: &str) -> Value {
        json!({ "type": "assistant", "timestamp": at, "message": {
            "role": "assistant", "model": "claude-test",
            "content": [{ "type": "text", "text": text }, { "type": "tool_use", "id": "t" }]
        } })
    }

    fn never(_: ProviderKind, _: &str, _: Millis) -> Known {
        Known::No
    }

    fn importable(outcomes: &[Outcome]) -> Vec<&SessionThread> {
        outcomes
            .iter()
            .filter_map(|o| match o {
                Outcome::Importable { thread, .. } => Some(thread),
                _ => None,
            })
            .collect()
    }

    fn setup() -> (Fixture, std::path::PathBuf) {
        let f = fixture();
        let app = f.repo("app", "");
        (f, app)
    }

    #[test]
    fn only_the_last_thirty_days_are_imported() {
        let (f, app) = setup();
        let lines = [assistant("hi there", "2026-01-01T00:00:01Z")];
        f.transcript("a", SESSION, &app, 10.0, &lines);
        f.transcript(
            "a",
            "0b1f8c3e-5d2a-4e7b-9c4d-1a2b3c4d5e70",
            &app,
            29.9,
            &lines,
        );
        f.transcript(
            "a",
            "0b1f8c3e-5d2a-4e7b-9c4d-1a2b3c4d5e71",
            &app,
            31.0,
            &lines,
        );
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        let threads = importable(&outcomes);
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].session_id, SESSION, "newest first");
        assert_eq!(outcomes.len(), 2, "the old one is not even a skip");
    }

    #[test]
    fn a_long_session_keeps_the_first_user_message_and_the_latest() {
        let (f, app) = setup();
        let mut lines = vec![];
        for i in 0..250 {
            lines.push(assistant(&format!("a{i}"), "2026-01-01T00:00:05Z"));
            lines.push(user(&format!("u{i}"), "2026-01-01T00:00:06Z"));
        }
        f.transcript("a", SESSION, &app, 1.0, &lines);
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        let thread = importable(&outcomes)[0];
        // 1 first record + 500 more
        assert_eq!(thread.messages.len(), MAX_IMPORTED_MESSAGES);
        assert_eq!(
            thread.messages[0].text, "hello",
            "the first user message stays"
        );
        assert_eq!(thread.messages.last().unwrap().text, "u249");
        assert_eq!(thread.messages[1].text, "u150");
        assert_eq!(thread.omitted, 501 - MAX_IMPORTED_MESSAGES);
        assert_eq!(thread.title, "hello");
        // The thread says so, right after the first user message.
        let (_, _, items) = history_of(thread, &ProjectId::from("p"), None, None);
        let ItemKind::Notice { message, .. } = &items[1].kind else {
            panic!("{:?}", items[1].kind);
        };
        assert!(
            message.starts_with("301 earlier messages were not imported. This thread keeps"),
            "{message}"
        );
        assert_eq!(omitted_notice(1).split(' ').nth(3), Some("was"));
    }

    #[test]
    fn a_session_that_fits_keeps_everything() {
        let (f, app) = setup();
        let lines = [
            assistant("one", "2026-01-01T00:00:05Z"),
            user("two", "2026-01-01T00:00:06Z"),
        ];
        f.transcript("a", SESSION, &app, 1.0, &lines);
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        let thread = importable(&outcomes)[0];
        let texts: Vec<_> = thread.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["hello", "one", "two"]);
        assert_eq!(thread.omitted, 0);
        assert!(thread.messages[1].assistant);
        assert_eq!(
            thread.messages[1].at,
            chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:05Z")
                .unwrap()
                .timestamp_millis()
        );
    }

    #[test]
    fn a_linked_worktrees_sessions_come_in_with_their_worktree() {
        let (f, app) = setup();
        let wt = f.linked_worktree(&app, "app-feature");
        let lines = [assistant("ok", "2026-01-01T00:00:05Z")];
        f.transcript("a", SESSION, &app, 2.0, &lines);
        f.transcript(
            "b",
            "0b1f8c3e-5d2a-4e7b-9c4d-1a2b3c4d5e70",
            &wt,
            1.0,
            &lines,
        );
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        assert_eq!(outcomes.len(), 2);
        let Outcome::Importable { worktree, .. } = &outcomes[0] else {
            panic!("{outcomes:?}");
        };
        assert_eq!(
            worktree.as_ref().unwrap(),
            &(path_string(&wt), Some("feature".to_owned()))
        );
        let Outcome::Importable { worktree, .. } = &outcomes[1] else {
            panic!("{outcomes:?}");
        };
        assert_eq!(*worktree, None);
    }

    #[test]
    fn other_folders_and_known_sessions_are_left_alone() {
        let (f, app) = setup();
        let other = f.repo("other", "");
        let lines = [assistant("ok", "2026-01-01T00:00:05Z")];
        f.transcript("a", SESSION, &app, 1.0, &lines);
        f.transcript(
            "b",
            "0b1f8c3e-5d2a-4e7b-9c4d-1a2b3c4d5e70",
            &other,
            1.0,
            &lines,
        );
        let outcomes = recent_threads(&f.env, &path_string(&app), &|_, s, _| {
            if s == SESSION { Known::Yes } else { Known::No }
        });
        assert!(matches!(outcomes.as_slice(), [Outcome::AlreadyImported]));
        assert!(recent_threads(&f.env, &path_string(&f.env.home), &never).is_empty());
    }

    #[test]
    fn a_session_in_two_files_comes_in_once() {
        let (f, app) = setup();
        let lines = [assistant("ok", "2026-01-01T00:00:05Z")];
        f.transcript("a", SESSION, &app, 1.0, &lines);
        f.transcript("b", SESSION, &app, 2.0, &lines);
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        assert!(matches!(
            outcomes.as_slice(),
            [Outcome::Importable { .. }, Outcome::Duplicate]
        ));
    }

    #[test]
    fn claudes_own_ui_is_not_conversation() {
        let (f, app) = setup();
        let lines = [
            user(
                "<command-name>/review</command-name>\n<command-message>review</command-message>\n<command-args>the parser</command-args>",
                "2026-01-01T00:00:01Z",
            ),
            user(
                "<local-command-stdout>done</local-command-stdout>",
                "2026-01-01T00:00:02Z",
            ),
            user("[Request interrupted by user]", "2026-01-01T00:00:03Z"),
            user("<bash-input>ls</bash-input>", "2026-01-01T00:00:04Z"),
            user(
                "<bash-stdout>a b</bash-stdout><bash-stderr></bash-stderr>",
                "2026-01-01T00:00:05Z",
            ),
            assistant("reviewed", "2026-01-01T00:00:06Z"),
            json!({ "type": "user", "isMeta": true, "message": { "content": "meta" } }),
            json!({ "type": "user", "isSidechain": true, "message": { "content": "side" } }),
            json!({ "type": "ai-title", "aiTitle": "Review the parser" }),
        ];
        let path = f.transcript("a", SESSION, &app, 1.0, &lines);
        let first = json!({ "type": "ai-title", "aiTitle": "Review the parser", "cwd": app.to_string_lossy() });
        let body = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{first}\n{body}")).unwrap();
        f.age(&path, 1.0);
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        let thread = importable(&outcomes)[0];
        let texts: Vec<_> = thread.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(
            texts,
            ["hello", "/review the parser", "!ls", "reviewed"],
            "commands show as typed, their output and interrupts are hidden"
        );
        assert_eq!(thread.title, "Review the parser");
    }

    #[test]
    fn bare_commands_and_claudes_own_errors_are_not_threads() {
        let (f, app) = setup();
        let errors = json!({ "type": "assistant", "message": {
            "model": "<synthetic>", "content": [{ "type": "text", "text": "Invalid API key" }]
        } });
        f.transcript("a", SESSION, &app, 1.0, &[errors]);
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        assert!(matches!(outcomes.as_slice(), [Outcome::Skipped]));
        let (f, app) = setup();
        let clear = user(
            "<command-name>/clear</command-name>",
            "2026-01-01T00:00:01Z",
        );
        let path = f.transcript("a", SESSION, &app, 1.0, &[]);
        let first = json!({ "type": "user", "cwd": app.to_string_lossy(), "sessionId": SESSION,
            "message": { "role": "user", "content": "<command-name>/clear</command-name>" } });
        std::fs::write(&path, format!("{first}\n{clear}\n")).unwrap();
        f.age(&path, 1.0);
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        assert!(matches!(outcomes.as_slice(), [Outcome::Skipped]));
    }

    #[test]
    fn titles_come_from_the_first_line_of_the_first_request() {
        assert_eq!(
            derive_title("  \nFix the bug\nmore").as_deref(),
            Some("Fix the bug")
        );
        assert_eq!(
            derive_title("<wake reason=\"x\">Check the build</wake>").as_deref(),
            Some("Check the build")
        );
        assert_eq!(derive_title(&"x".repeat(150)).unwrap().len(), 100);
        assert_eq!(derive_title("   "), None);
        assert!(is_resumable_session_id(SESSION));
        assert!(!is_resumable_session_id("session-1"));
        let imported_thread_id = |s| imported_thread_id(ProviderKind::ClaudeCode, s);
        assert_ne!(imported_thread_id("a"), imported_thread_id("b"));
        assert_eq!(imported_thread_id("a"), imported_thread_id("a"));
    }

    #[test]
    fn one_call_reads_at_most_a_hundred_sessions() {
        let (f, app) = setup();
        let lines = [assistant("ok", "2026-01-01T00:00:05Z")];
        for i in 0..105 {
            f.transcript(
                "a",
                &format!("session-{i:03}"),
                &app,
                1.0 + f64::from(i) / 1000.0,
                &lines,
            );
        }
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        assert_eq!(importable(&outcomes).len(), MAX_IMPORT_TRANSCRIPTS);
        let skipped = outcomes
            .iter()
            .filter(|o| matches!(o, Outcome::Skipped))
            .count();
        assert_eq!(skipped, 5);
        assert_eq!(
            importable(&outcomes)[0].session_id,
            "session-000",
            "newest first"
        );
    }

    #[test]
    fn a_transcript_that_changes_while_read_is_skipped() {
        let (f, app) = setup();
        let path = f.transcript(
            "a",
            SESSION,
            &app,
            1.0,
            &[assistant("ok", "2026-01-01T00:00:05Z")],
        );
        let collected = collect(&f.env);
        let mut stale = collected.candidates[0].transcripts[0].clone();
        assert!(read_transcript(&stale).is_some());
        std::fs::write(&path, "{}\n").unwrap();
        stale.size += 1;
        assert!(read_transcript(&stale).is_none());
    }

    #[test]
    fn messages_sent_while_claude_worked_are_imported() {
        let (f, app) = setup();
        let queued = |prompt: Value, mode: &str, meta: bool| {
            json!({ "type": "attachment", "timestamp": "2026-01-01T00:00:01Z", "attachment": {
                "type": "queued_command", "prompt": prompt, "commandMode": mode, "isMeta": meta } })
        };
        f.transcript(
            "a",
            SESSION,
            &app,
            1.0,
            &[
                queued(json!("Also add a test"), "prompt", false),
                queued(
                    json!([{ "type": "text", "text": "And docs" }]),
                    "prompt",
                    false,
                ),
                queued(json!("from another agent"), "prompt", true),
                queued(json!("<task-notification>x"), "task-notification", false),
                json!({ "type": "attachment", "attachment": { "type": "todo", "content": [1] } }),
                assistant("Done", "2026-01-01T00:00:02Z"),
            ],
        );
        let outcomes = recent_threads(&f.env, &path_string(&app), &never);
        let threads = importable(&outcomes);
        let texts: Vec<(bool, &str)> = threads[0]
            .messages
            .iter()
            .map(|m| (m.assistant, m.text.as_str()))
            .collect();
        assert_eq!(
            texts,
            [
                (false, "hello"),
                (false, "Also add a test"),
                (false, "And docs"),
                (true, "Done")
            ]
        );
    }

    #[test]
    fn injected_context_does_not_name_a_session() {
        for text in [
            "<system-reminder>Be brief</system-reminder>\nFix it",
            "<ide_opened_file>The user opened a.rs</ide_opened_file><ide_selection>x\ny</ide_selection>\nFix it",
            "<project id=\"chan_1\" type=\"project\">notes</project>\n\nFix it",
        ] {
            assert_eq!(derive_title(text).as_deref(), Some("Fix it"), "{text}");
        }
        assert_eq!(
            derive_title("Why <system-reminder>x</system-reminder>").as_deref(),
            Some("Why <system-reminder>x</system-reminder>")
        );
        assert_eq!(
            derive_title("<project id=\"chan_1\" type=\"project\">notes"),
            None
        );
    }
}
