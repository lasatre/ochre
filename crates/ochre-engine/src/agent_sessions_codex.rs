//! Codex's own sessions, for the project scan and the import (the Codex parts of T3's
//! `AgentSessionScanner.ts`): rollouts under `<CODEX_HOME>/sessions/<year>/<month>/<day>`, older
//! ones compressed. A rewound thread goes on in a new rollout that inherits the start of the one
//! it replaced; archived rollouts are read only for such a start and never offered.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use ochre_core::{Millis, ProviderKind};
use serde::Deserialize;
use serde_json::Value;

use crate::agent_sessions::{MAX_DISCOVERY_OPERATIONS, Transcript, mtime_ms};
use crate::agent_sessions_import::{
    Content, MAX_IMPORT_HISTORY_BYTES, MAX_IMPORTED_MESSAGES, Parsed, SessionMessage,
    SessionThread, extract_text, request_title, same_file, timestamp_ms,
};

const MAX_SESSION_INDEX_BYTES: u64 = 1024 * 1024;
const MAX_PROJECT_ROOT_ROWS: u32 = 100_000;
const MAX_IMPORT_RECORDS: usize = 100_000;

/// The ids at the end of a rollout's file name: its thread's, and its own when a rewind made it.
fn rollout_ids(path: &Path) -> Option<(String, Option<String>)> {
    let name = path.file_name()?.to_str()?.to_lowercase();
    let stem = name
        .strip_suffix(".zst")
        .unwrap_or(&name)
        .strip_suffix(".jsonl")?;
    let (stem, own) = match stem.rsplit_once('_') {
        Some((head, own)) if is_uuid(own) => (head, Some(own.to_owned())),
        _ => (stem, None),
    };
    let thread = stem.get(stem.len().checked_sub(36)?..)?;
    (is_uuid(thread) && stem[..stem.len() - 36].ends_with('-')).then(|| (thread.to_owned(), own))
}

pub(crate) fn thread_id_of(path: &Path) -> Option<String> {
    rollout_ids(path).map(|(thread, _)| thread)
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// A transcript's bytes, unpacked when Codex compressed it.
pub(crate) fn open(path: &Path) -> Option<Box<dyn Read>> {
    let file = std::fs::File::open(path).ok()?;
    if path.extension().is_some_and(|e| e == "zst") {
        let unpacked = ruzstd::decoding::StreamingDecoder::new(BufReader::new(file)).ok()?;
        return Some(Box::new(unpacked));
    }
    Some(Box::new(file))
}

/// Codex's rollouts, newest day first, within T3's operation budget.
pub(crate) fn discover(home: &Path) -> (Vec<Transcript>, bool) {
    let mut ops = MAX_DISCOVERY_OPERATIONS;
    let mut truncated = false;
    let mut list = |dir: &Path, ops: &mut u64| -> Vec<String> {
        if *ops == 0 {
            truncated = true;
            return vec![];
        }
        *ops -= 1;
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort_by(|a, b| b.cmp(a));
        names
    };
    let sessions = home.join("sessions");
    let mut found = vec![];
    for year in list(&sessions, &mut ops) {
        for month in list(&sessions.join(&year), &mut ops) {
            for day in list(&sessions.join(&year).join(&month), &mut ops) {
                let dir = sessions.join(&year).join(&month).join(&day);
                for entry in list(&dir, &mut ops) {
                    let rollout = entry.starts_with("rollout-")
                        && (entry.ends_with(".jsonl") || entry.ends_with(".jsonl.zst"));
                    if rollout && ops > 0 {
                        ops -= 1;
                        found.push(dir.join(entry));
                    }
                }
            }
        }
    }
    truncated |= ops == 0;
    let roots = project_roots(home);
    let transcripts = found
        .into_iter()
        .filter_map(|path| {
            let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file())?;
            Some(Transcript {
                source: ProviderKind::Codex,
                mtime_ms: mtime_ms(&meta)?,
                size: meta.len(),
                project_root: thread_id_of(&path).and_then(|id| roots.get(&id).cloned()),
                path,
            })
        })
        .collect();
    (transcripts, truncated)
}

/// The project folder of each chat that has one. Codex records it only in its database; moving a
/// chat leaves the folder in its rollout as it was.
fn project_roots(home: &Path) -> HashMap<String, String> {
    let read = || -> rusqlite::Result<HashMap<String, String>> {
        let db = rusqlite::Connection::open_with_flags(
            home.join("state_5.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(std::time::Duration::from_millis(100))?;
        let mut rows = db.prepare(
            "SELECT threads.id, project_roots.path
             FROM threads JOIN project_roots ON project_roots.project_id = threads.project_id
             ORDER BY threads.rowid DESC, project_roots.position LIMIT ?1",
        )?;
        let mut out = HashMap::new();
        for row in rows.query_map([MAX_PROJECT_ROOT_ROWS], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let Ok((id, root)) = row else { continue };
            if !root.trim().is_empty() {
                out.entry(id).or_insert(root);
            }
        }
        Ok(out)
    };
    if !home.join("state_5.sqlite").is_file() {
        return HashMap::new();
    }
    read().unwrap_or_default()
}

/// The first record of a subagent's rollout: its work belongs to its parent's session.
pub(crate) fn is_subagent(record: &Value) -> bool {
    record["type"] == "session_meta"
        && record["payload"]["source"]
            .as_object()
            .is_some_and(|s| s.contains_key("subagent") || s.contains_key("subAgent"))
}

// -- records ---------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    cwd: Option<String>,
    payload: Option<Payload>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Payload {
    id: Option<String>,
    session_id: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    role: Option<String>,
    message: Option<String>,
    model: Option<String>,
    cwd: Option<String>,
    history_base: Option<Value>,
    content: Option<Content>,
    #[serde(rename = "internal_chat_message_metadata_passthrough")]
    metadata: Option<Value>,
}

enum Kind<'a> {
    Meta(&'a Payload),
    Context(&'a Payload),
    /// What the user typed (`event_msg`).
    Typed(&'a str),
    /// A message of the model's history, which can repeat what the user typed.
    Response {
        assistant: bool,
        text: String,
    },
}

fn trimmed(text: Option<&String>) -> Option<&str> {
    text.map(|t| t.trim()).filter(|t| !t.is_empty())
}

impl Record {
    fn kind(&self) -> Option<Kind<'_>> {
        let payload = self.payload.as_ref()?;
        match (self.kind.as_deref()?, payload.kind.as_deref()) {
            ("session_meta", _) => Some(Kind::Meta(payload)),
            ("turn_context", _) => Some(Kind::Context(payload)),
            ("event_msg", Some("user_message")) => {
                Some(Kind::Typed(payload.message.as_deref().unwrap_or_default()))
            }
            ("response_item", Some("message")) => {
                let assistant = match payload.role.as_deref()? {
                    "assistant" => true,
                    "user" => false,
                    _ => return None,
                };
                Some(Kind::Response {
                    assistant,
                    text: extract_text(payload.content.as_ref()),
                })
            }
            _ => None,
        }
    }

    fn cwd(&self) -> Option<&str> {
        trimmed(self.cwd.as_ref())
            .or_else(|| trimmed(self.payload.as_ref().and_then(|p| p.cwd.as_ref())))
    }

    /// The memory it holds, roughly: the text of its message.
    fn weight(&self) -> u64 {
        let Some(p) = &self.payload else { return 0 };
        let content = match &p.content {
            Some(Content::Text(t)) => t.len(),
            Some(Content::Blocks(blocks)) => blocks
                .iter()
                .map(|b| b.text.as_ref().map_or(0, String::len) + 32)
                .sum(),
            None => 0,
        };
        (content + p.message.as_ref().map_or(0, String::len) + 64) as u64
    }
}

/// The rollout a rewound one goes on from, and how many bytes of it still count.
fn history_base(records: &[Record]) -> Option<(String, u64)> {
    let meta = records
        .iter()
        .find(|r| r.kind.as_deref() == Some("session_meta"))?;
    let base = meta.payload.as_ref()?.history_base.as_ref()?;
    Some((
        base["thread_id"].as_str()?.to_lowercase(),
        base["end_byte_offset"].as_u64()?,
    ))
}

/// The records an import needs from the first `limit` bytes of a rollout, or from all of it.
/// `None` when it changed under the read, cannot be read, or holds more than the budgets allow.
fn read_records(
    path: &Path,
    limit: Option<u64>,
    bytes_left: &mut u64,
    history: &mut u64,
) -> Option<Vec<Record>> {
    let most = limit.unwrap_or(*bytes_left).min(*bytes_left);
    if limit.is_some_and(|l| l > most) {
        return None;
    }
    // One byte more says whether a whole rollout fits.
    let mut reader = BufReader::with_capacity(
        32 * 1024,
        open(path)?.take(most + u64::from(limit.is_none())),
    );
    let (mut records, mut line, mut read) = (vec![], Vec::new(), 0_u64);
    loop {
        line.clear();
        let n = reader.read_until(b'\n', &mut line).ok()?;
        if n == 0 {
            break;
        }
        read += n as u64;
        let Ok(record) = serde_json::from_slice::<Record>(&line) else {
            continue;
        };
        if record.kind().is_none() && record.cwd().is_none() {
            continue;
        }
        *history += record.weight();
        records.push(record);
        if *history > MAX_IMPORT_HISTORY_BYTES || records.len() > MAX_IMPORT_RECORDS {
            return None;
        }
    }
    if read > most || limit.is_some_and(|l| read < l) {
        return None;
    }
    *bytes_left -= read;
    Some(records)
}

// -- one home's sessions -----------------------------------------------------------------------

/// What reading sessions of one Codex home needs besides the rollouts themselves.
pub(crate) struct Home {
    dir: PathBuf,
    /// Rollouts by id, those Codex still lists.
    rollouts: HashMap<String, PathBuf>,
    archived: Option<HashMap<String, PathBuf>>,
    names: Option<HashMap<String, String>>,
}

pub(crate) struct Session {
    pub cwd: Option<String>,
    pub parsed: Parsed,
}

fn index<'a>(paths: impl IntoIterator<Item = &'a Path>) -> HashMap<String, PathBuf> {
    paths
        .into_iter()
        .filter_map(|p| {
            let (thread, own) = rollout_ids(p)?;
            Some((own.unwrap_or(thread), p.to_path_buf()))
        })
        .collect()
}

impl Home {
    pub fn new<'a>(dir: &Path, rollouts: impl IntoIterator<Item = &'a Path>) -> Self {
        Self {
            dir: dir.to_path_buf(),
            rollouts: index(rollouts),
            archived: None,
            names: None,
        }
    }

    fn rollout(&mut self, id: &str) -> Option<PathBuf> {
        if let Some(found) = self.rollouts.get(id) {
            return Some(found.clone());
        }
        let dir = self.dir.join("archived_sessions");
        self.archived
            .get_or_insert_with(|| {
                let paths: Vec<PathBuf> = std::fs::read_dir(dir)
                    .map(|rd| rd.flatten().map(|e| e.path()).collect())
                    .unwrap_or_default();
                index(paths.iter().map(PathBuf::as_path))
            })
            .get(id)
            .cloned()
    }

    /// The name the user gave a session. Codex appends an entry per rename; the newest that is
    /// not empty counts.
    fn name(&mut self, session: &str) -> Option<String> {
        let path = self.dir.join("session_index.jsonl");
        self.names
            .get_or_insert_with(|| read_names(&path).unwrap_or_default())
            .get(session)
            .cloned()
    }

    /// Reads one rollout with what it inherits. `None` when it cannot be read.
    pub fn read(&mut self, transcript: &Transcript, bytes_left: &mut u64) -> Option<Session> {
        if !same_file(transcript) {
            return None;
        }
        let mut history = 0;
        let records = read_records(&transcript.path, None, bytes_left, &mut history)?;
        if !same_file(transcript) {
            return None;
        }
        let cwd = records.iter().find_map(|r| r.cwd()).map(str::to_owned);
        // Without all of what it inherits a rewound rollout is imported on its own.
        let inherited = self.inherited(&records, bytes_left, &mut history);
        let whole = inherited.is_some();
        let mut all = inherited.unwrap_or_default();
        all.extend(records);
        let mut parsed = parse(&all, transcript.mtime_ms);
        match &mut parsed {
            Parsed::Thread(thread) => {
                if let Some(name) = self.name(&thread.session_id) {
                    thread.title = name;
                }
            }
            // The conversation may be in the part that could not be read.
            Parsed::Empty if !whole => parsed = Parsed::Unusable,
            _ => {}
        }
        Some(Session { cwd, parsed })
    }

    fn inherited(
        &mut self,
        records: &[Record],
        bytes_left: &mut u64,
        history: &mut u64,
    ) -> Option<Vec<Record>> {
        let mut parts: Vec<Vec<Record>> = vec![];
        let mut seen = HashSet::new();
        let mut base = history_base(records);
        while let Some((id, end)) = base {
            if !seen.insert(id.clone()) {
                return None;
            }
            let path = self.rollout(&id)?;
            let mut part = read_records(&path, Some(end), bytes_left, history)?;
            base = history_base(&part);
            // The rollout's own first record names the thread; an inherited one may name the
            // thread it was forked from.
            part.retain(|r| r.kind.as_deref() != Some("session_meta"));
            parts.push(part);
        }
        Some(parts.into_iter().rev().flatten().collect())
    }
}

fn read_names(path: &Path) -> Option<HashMap<String, String>> {
    #[derive(Deserialize)]
    struct Entry {
        id: String,
        thread_name: String,
    }
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    // A read of the end starts a byte early, so a newline there keeps the first whole entry.
    let start = size.saturating_sub(MAX_SESSION_INDEX_BYTES + 1);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = vec![];
    file.take(size - start).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let text = match text.find('\n') {
        Some(at) if start > 0 => &text[at + 1..],
        _ => &text,
    };
    Some(
        text.lines()
            .filter_map(|l| serde_json::from_str::<Entry>(l).ok())
            .map(|e| (e.id, e.thread_name.trim().to_owned()))
            .filter(|(_, name)| !name.is_empty())
            .collect(),
    )
}

// -- parsing ---------------------------------------------------------------------------------

/// The copies of what the user typed among a turn's response items, by their record's place: a
/// turn whose metadata ties one of them to a typed message holds only copies.
fn repeated_prompts(records: &[Record]) -> HashSet<usize> {
    #[derive(Default)]
    struct Turn {
        typed: HashSet<String>,
        responses: Vec<(usize, String, String)>,
    }
    let mut out = HashSet::new();
    let mut turn = Turn::default();
    let mut finish = |turn: &mut Turn| {
        let turn = std::mem::take(turn);
        let ids: HashSet<&str> = turn
            .responses
            .iter()
            .filter(|(_, _, text)| turn.typed.contains(text))
            .map(|(_, id, _)| id.as_str())
            .collect();
        out.extend(
            turn.responses
                .iter()
                .filter(|(_, id, _)| ids.contains(id.as_str()))
                .map(|(at, ..)| *at),
        );
    };
    for (at, record) in records.iter().enumerate() {
        match record.kind() {
            Some(Kind::Response {
                assistant: true, ..
            }) => finish(&mut turn),
            Some(Kind::Typed(text)) if !text.trim().is_empty() => {
                turn.typed.insert(text.trim().to_owned());
            }
            Some(Kind::Response { text, .. }) if !text.is_empty() => {
                let id = record
                    .payload
                    .as_ref()
                    .and_then(|p| p.metadata.as_ref())
                    .and_then(|m| m["turn_id"].as_str())
                    .filter(|id| !id.trim().is_empty());
                if let Some(id) = id {
                    turn.responses
                        .push((at, id.to_owned(), text.trim().to_owned()));
                }
            }
            _ => {}
        }
    }
    finish(&mut turn);
    out
}

struct Kept {
    message: SessionMessage,
    /// From the model's history, not from what the user typed.
    response: bool,
    seq: usize,
}

fn parse(records: &[Record], mtime_ms: Millis) -> Parsed {
    let repeated = repeated_prompts(records);
    let mut session_id = String::new();
    let mut model = None;
    let mut title = None;
    let mut first: Option<(usize, SessionMessage)> = None;
    let mut messages: VecDeque<Kept> = VecDeque::new();
    let mut count = 0_usize;
    for (at, record) in records.iter().enumerate() {
        let (assistant, text, response) = match record.kind() {
            Some(Kind::Meta(p)) => {
                if session_id.is_empty()
                    && let Some(id) = trimmed(p.id.as_ref()).or(trimmed(p.session_id.as_ref()))
                {
                    session_id = id.to_owned();
                }
                continue;
            }
            Some(Kind::Context(p)) => {
                if let Some(m) = trimmed(p.model.as_ref()) {
                    model = Some(m.to_owned());
                }
                continue;
            }
            Some(Kind::Typed(text)) if !text.trim().is_empty() => {
                // The same prompt can be in both forms: the typed one stays.
                let copy = messages
                    .iter()
                    .rposition(|m| {
                        m.message.assistant || m.response && m.message.text.trim() == text.trim()
                    })
                    .filter(|i| !messages[*i].message.assistant);
                if let Some(copy) = copy.and_then(|i| messages.remove(i)) {
                    count -= 1;
                    if first.as_ref().is_some_and(|(seq, _)| *seq == copy.seq) {
                        first = None;
                    }
                }
                (false, text.to_owned(), false)
            }
            Some(Kind::Response { assistant, text }) if !text.is_empty() => {
                let typed_before = || {
                    messages
                        .iter()
                        .rev()
                        .take_while(|m| !m.message.assistant)
                        .any(|m| !m.response && m.message.text.trim() == text.trim())
                };
                if !assistant && (repeated.contains(&at) || typed_before()) {
                    continue;
                }
                (assistant, text, !assistant)
            }
            _ => continue,
        };
        let message = SessionMessage {
            assistant,
            text,
            at: timestamp_ms(record.timestamp.as_deref(), mtime_ms),
        };
        if !assistant {
            if first.is_none() {
                first = Some((at, message.clone()));
            }
            if title.is_none() {
                title = derive_title(&message.text);
            }
        }
        count += 1;
        messages.push_back(Kept {
            message,
            response,
            seq: at,
        });
        if messages.len() > MAX_IMPORTED_MESSAGES {
            messages.pop_front();
        }
    }
    if messages.is_empty() {
        return Parsed::Empty;
    }
    let Some((first_seq, first)) = first.filter(|_| !session_id.is_empty()) else {
        return Parsed::Unusable;
    };
    let held = messages.iter().any(|m| m.seq == first_seq);
    let tail = if held {
        0
    } else {
        messages.len().saturating_sub(MAX_IMPORTED_MESSAGES - 1)
    };
    let kept: Vec<SessionMessage> = (!held)
        .then_some(first)
        .into_iter()
        .chain(messages.into_iter().skip(tail).map(|m| m.message))
        .collect();
    Parsed::Thread(SessionThread {
        provider: ProviderKind::Codex,
        session_id,
        title: title.unwrap_or_else(|| "Imported thread".to_owned()),
        model,
        created_ms: kept.first().map_or(mtime_ms, |m| m.at),
        updated_ms: mtime_ms,
        omitted: count.saturating_sub(kept.len()),
        messages: kept,
    })
}

const PREAMBLE_TAGS: [&str; 8] = [
    "recommended_plugins",
    "environment_context",
    "user_instructions",
    "INSTRUCTIONS",
    "in-app-browser-context",
    "external_codex_apps_open_page",
    "image",
    "user_action",
];

/// The request in a user message. Codex records setup context, image tags (or why an image could
/// not be read) and the outcome of `/review` ahead of it, and a `!` shell run as a message of its
/// own, which names nothing.
fn derive_title(text: &str) -> Option<String> {
    if text.trim_start().starts_with("<user_shell_command>") {
        return None;
    }
    let mut rest = text;
    while let Some(after) = skip_preamble(rest.trim_start()) {
        rest = after;
    }
    request_title(rest)
}

fn skip_preamble(text: &str) -> Option<&str> {
    let end_of_line = |t: &'static str| {
        let after = text.strip_prefix(t)?;
        Some(&after[after.find('\n').unwrap_or(after.len())..])
    };
    if let Some(after) = text.strip_prefix("## My request for Codex:") {
        return Some(after);
    }
    if let Some(after) = text.strip_prefix("# AGENTS.md instructions") {
        let word = after
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_');
        return (!word)
            .then(|| end_of_line("# AGENTS.md instructions"))
            .flatten();
    }
    if let Some(after) = text.strip_prefix("Codex could not read the local image at `") {
        let line = &after[..after.find('\n').unwrap_or(after.len())];
        return line.contains("`:").then(|| &after[line.len()..]);
    }
    let body = text.strip_prefix('<')?;
    let tag = PREAMBLE_TAGS.iter().find(|t| {
        body.strip_prefix(**t)
            .is_some_and(|r| r.starts_with('>') || r.starts_with(char::is_whitespace))
    })?;
    let open = body.find('>')?;
    let close = format!("</{tag}>");
    let at = body[open + 1..].find(&close)?;
    Some(&body[open + 1 + at + close.len()..])
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use crate::agent_sessions::tests::{Fixture, fixture};
    use crate::agent_sessions_import::{Known, Outcome, recent_threads};
    use serde_json::json;

    const A: &str = "019fcfd6-17bb-72f0-ae12-a1f2dee6e3e5";
    const B: &str = "019fcfd6-2883-77e0-9013-4410ede70371";
    const C: &str = "019fcfd6-2ef7-7932-9ff5-dea6ad6f4daf";

    fn meta(id: &str, cwd: &Path) -> Value {
        json!({ "timestamp": "2026-01-01T00:00:00Z", "type": "session_meta",
                "payload": { "id": id, "cwd": cwd.to_string_lossy(), "source": "cli" } })
    }

    fn typed(text: &str) -> Value {
        json!({ "timestamp": "2026-01-01T00:00:01Z", "type": "event_msg",
                "payload": { "type": "user_message", "message": text, "images": [] } })
    }

    fn response(role: &str, text: &str) -> Value {
        json!({ "timestamp": "2026-01-01T00:00:02Z", "type": "response_item",
                "payload": { "type": "message", "role": role,
                    "content": [{ "type": "input_text", "text": text },
                                { "type": "input_image", "image_url": "data:x" }] } })
    }

    fn lines(records: &[Value]) -> String {
        records.iter().map(|r| format!("{r}\n")).collect()
    }

    /// A rollout named as Codex names it, last written `age` days before the fixture's now.
    fn rollout(f: &Fixture, name: &str, age: f64, body: &[u8]) -> PathBuf {
        let dir = f.codex().join("sessions/2026/01/02");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("rollout-2026-01-02T03-04-05-{name}"));
        std::fs::write(&path, body).unwrap();
        f.age(&path, age);
        path
    }

    fn setup() -> (Fixture, PathBuf) {
        let mut f = fixture();
        f.env.codex_home = Some(f.codex());
        let app = f.repo("app", "");
        (f, app)
    }

    fn import(f: &Fixture, root: &Path) -> Vec<Outcome> {
        recent_threads(&f.env, root.to_str().unwrap(), &|_, _, _| Known::No)
    }

    fn threads(outcomes: Vec<Outcome>) -> Vec<SessionThread> {
        outcomes
            .into_iter()
            .filter_map(|o| match o {
                Outcome::Importable { thread, .. } => Some(thread),
                _ => None,
            })
            .collect()
    }

    fn texts(thread: &SessionThread) -> Vec<&str> {
        thread.messages.iter().map(|m| m.text.as_str()).collect()
    }

    #[test]
    fn a_folder_worked_in_with_both_agents_is_one_project() {
        let (f, app) = setup();
        f.transcript("a", "0b1f8c3e-5d2a-4e7b-9c4d-1a2b3c4d5e6f", &app, 3.0, &[]);
        let body = lines(&[meta(A, &app), typed("hi")]);
        rollout(&f, &format!("{A}.jsonl"), 1.0, body.as_bytes());
        // A rewind of the same thread is no second session.
        rollout(&f, &format!("{A}_{B}.jsonl"), 0.5, body.as_bytes());
        let scan = f.scan();
        assert_eq!(scan.candidates.len(), 1);
        let c = &scan.candidates[0];
        assert_eq!(c.sources, [ProviderKind::ClaudeCode, ProviderKind::Codex]);
        assert_eq!(c.thread_count, 2);
    }

    #[test]
    fn subagents_and_archived_sessions_are_not_offered() {
        let (f, app) = setup();
        let mut sub = meta(A, &app);
        sub["payload"]["source"] = json!({ "subagent": { "thread_spawn": {} } });
        // A later record names the folder again; the first one decides.
        let context =
            json!({ "type": "turn_context", "payload": { "cwd": app.to_string_lossy() } });
        rollout(
            &f,
            &format!("{A}.jsonl"),
            1.0,
            lines(&[sub, context, typed("x")]).as_bytes(),
        );
        let archive = f.codex().join("archived_sessions");
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(
            archive.join(format!("rollout-2026-01-02T03-04-05-{B}.jsonl")),
            lines(&[meta(B, &app), typed("old")]),
        )
        .unwrap();
        assert!(f.scan().candidates.is_empty());
        assert!(import(&f, &app).is_empty());
    }

    #[test]
    fn a_prompt_in_both_forms_is_one_message() {
        let (f, app) = setup();
        let tied = |text: &str| {
            let mut r = response("user", text);
            r["payload"]["internal_chat_message_metadata_passthrough"] = json!({ "turn_id": "t1" });
            r
        };
        let body = lines(&[
            meta(A, &app),
            json!({ "type": "turn_context", "payload": { "model": "gpt-x", "cwd": app.to_string_lossy() } }),
            // Setup context and the prompt, tied to one turn: only the typed prompt is a message.
            tied("<environment_context>\n</environment_context>"),
            tied("fix it"),
            typed("fix it"),
            response("assistant", "fixed"),
            typed("again"),
            response("user", "again"),
            response("assistant", "done"),
            // Without a typed form the response item is all there is.
            response("user", "from an old Codex"),
        ]);
        rollout(&f, &format!("{A}.jsonl"), 1.0, body.as_bytes());
        let found = threads(import(&f, &app));
        assert_eq!(found.len(), 1);
        assert_eq!(
            texts(&found[0]),
            ["fix it", "fixed", "again", "done", "from an old Codex"]
        );
        assert_eq!(found[0].session_id, A);
        assert_eq!(found[0].title, "fix it");
        assert_eq!(found[0].model.as_deref(), Some("gpt-x"));
    }

    #[test]
    fn titles_skip_what_codex_puts_ahead_of_the_request() {
        for (text, title) in [
            (
                "<environment_context a=\"b\">\n<cwd>/x</cwd>\n</environment_context>\n\nDo it\nnow",
                Some("Do it"),
            ),
            (
                "# AGENTS.md instructions for /repo\n\n<INSTRUCTIONS>\nbe nice\n</INSTRUCTIONS>\nShip",
                Some("Ship"),
            ),
            (
                "# AGENTS.md instructionsX",
                Some("# AGENTS.md instructionsX"),
            ),
            ("## My request for Codex:\nGo", Some("Go")),
            (
                "Codex could not read the local image at `a.png`: gone\nLook",
                Some("Look"),
            ),
            (
                "<image name=x></image>\nWhat is this?",
                Some("What is this?"),
            ),
            ("<imagery>", Some("<imagery>")),
            ("<user_shell_command>ls</user_shell_command>", None),
            ("<user_instructions>only</user_instructions>", None),
        ] {
            assert_eq!(derive_title(text).as_deref(), title, "{text}");
        }
    }

    #[test]
    fn a_name_the_user_gave_wins() {
        let (f, app) = setup();
        rollout(
            &f,
            &format!("{A}.jsonl"),
            1.0,
            lines(&[meta(A, &app), typed("hi")]).as_bytes(),
        );
        std::fs::write(
            f.codex().join("session_index.jsonl"),
            lines(&[
                json!({ "id": A, "thread_name": "First" }),
                json!({ "id": A, "thread_name": " Second " }),
                json!({ "id": A, "thread_name": "  " }),
                json!({ "id": B, "thread_name": "Other" }),
            ]),
        )
        .unwrap();
        assert_eq!(threads(import(&f, &app))[0].title, "Second");
    }

    #[test]
    fn a_rewound_session_keeps_the_part_it_inherits_also_from_the_archive() {
        let (f, app) = setup();
        let kept = lines(&[meta(A, &app), typed("one"), response("assistant", "first")]);
        let old = format!(
            "{kept}{}",
            lines(&[typed("two"), response("assistant", "second")])
        );
        let base = |id: &str, end: usize| {
            let mut m = meta(A, &app);
            m["payload"]["history_base"] = json!({ "thread_id": id, "end_byte_offset": end });
            m
        };
        rollout(&f, &format!("{A}.jsonl"), 2.0, old.as_bytes());
        rollout(
            &f,
            &format!("{A}_{B}.jsonl"),
            1.0,
            lines(&[
                base(A, kept.len()),
                typed("other"),
                response("assistant", "third"),
            ])
            .as_bytes(),
        );
        let outcomes = import(&f, &app);
        assert_eq!(
            outcomes.len(),
            1,
            "the replaced rollout is not a session: {outcomes:?}"
        );
        let found = threads(outcomes);
        assert_eq!(texts(&found[0]), ["one", "first", "other", "third"]);

        // The replaced rollout went to the archive, compressed or not.
        let archive = f.codex().join("archived_sessions");
        std::fs::create_dir_all(&archive).unwrap();
        let name = format!("rollout-2026-01-02T03-04-05-{A}.jsonl");
        std::fs::rename(
            f.codex().join("sessions/2026/01/02").join(&name),
            archive.join(&name),
        )
        .unwrap();
        assert_eq!(
            texts(&threads(import(&f, &app))[0]),
            ["one", "first", "other", "third"]
        );

        // Gone, the rest is imported on its own.
        std::fs::remove_file(archive.join(&name)).unwrap();
        assert_eq!(texts(&threads(import(&f, &app))[0]), ["other", "third"]);
        // And one with nothing of its own cannot say what it was.
        rollout(
            &f,
            &format!("{C}.jsonl"),
            1.0,
            lines(&[base(B, 9_999_999)]).as_bytes(),
        );
        assert!(
            import(&f, &app)
                .iter()
                .any(|o| matches!(o, Outcome::Skipped))
        );
    }

    #[test]
    fn compressed_rollouts_are_read() {
        let (f, app) = setup();
        let body = lines(&[meta(A, &app), typed("packed"), response("assistant", "yes")]);
        let packed = ruzstd::encoding::compress_to_vec(
            body.as_bytes(),
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        rollout(&f, &format!("{A}.jsonl.zst"), 1.0, &packed);
        assert_eq!(f.scan().candidates[0].thread_count, 1);
        assert_eq!(texts(&threads(import(&f, &app))[0]), ["packed", "yes"]);
    }

    #[test]
    fn a_chat_in_codexs_own_folder_counts_for_its_project() {
        let (f, app) = setup();
        let chat = f.env.home.join("Documents/Codex/2026-01-02");
        std::fs::create_dir_all(&chat).unwrap();
        rollout(
            &f,
            &format!("{A}.jsonl"),
            1.0,
            lines(&[meta(A, &chat), typed("hi")]).as_bytes(),
        );
        assert!(f.scan().candidates.is_empty());
        let db = rusqlite::Connection::open(f.codex().join("state_5.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE threads (id TEXT, project_id TEXT);
             CREATE TABLE project_roots (project_id TEXT, path TEXT, position INTEGER);",
        )
        .unwrap();
        db.execute("INSERT INTO threads VALUES (?1, 'p')", [A])
            .unwrap();
        db.execute(
            "INSERT INTO project_roots VALUES ('p', ?1, 0)",
            [app.to_str().unwrap()],
        )
        .unwrap();
        assert_eq!(f.scan().candidates[0].title, "app");
        assert_eq!(threads(import(&f, &app)).len(), 1);
    }

    #[test]
    fn a_long_session_keeps_its_first_prompt_and_the_latest_messages() {
        let (f, app) = setup();
        let mut records = vec![meta(A, &app), typed("the task")];
        for i in 0..150 {
            records.push(response("assistant", &format!("a{i}")));
            records.push(typed(&format!("u{i}")));
        }
        rollout(&f, &format!("{A}.jsonl"), 1.0, lines(&records).as_bytes());
        let found = threads(import(&f, &app));
        let shown = texts(&found[0]);
        assert_eq!(shown.len(), MAX_IMPORTED_MESSAGES);
        assert_eq!((shown[0], *shown.last().unwrap()), ("the task", "u149"));
        assert_eq!(found[0].omitted, 101);
    }
}
