//! T3's Workflows workspace (`WorkflowInbox.tsx`, `workflowInbox.logic.ts`): a dense list to scan
//! and filter with the picked row beside it. A question is decided right there; "Needs you" moves
//! on to the next one once an answer lands, "All runs" stays on the run.

use std::collections::BTreeMap;

use crate::broadcast::{TextArea, TextInput};
use ochre_core::Millis;
use ochre_i18n::{jsx, t};
use ochre_wire::method;
use ochre_wire::workflows::{Progress, Question, Run, RunView, Signal};
use rune::{Color, El, Key, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};
use serde_json::{Value, json};

use crate::app::AppState;
use crate::icons;
use crate::layout::{flow, narrow, tap};
use crate::model_picker::kbd;
use crate::pr_detail::{Tone, xs_button};
use crate::view::glyph;

/// Past this long without a change, a run that says it is working is worth a second look.
const QUIET_MS: Millis = 15 * 60_000;
const TRACK_SLOTS: u32 = 8;
const FILTER_KEY: &str = "workflow-filter-input";
const REASON_KEY: &str = "workflow-reason-input";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scope {
    #[default]
    NeedsYou,
    All,
}

/// A row of the list in either scope: an open question with its run, or a whole run.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub(crate) key: String,
    pub(crate) run_id: String,
    pub(crate) run: Option<Run>,
    pub(crate) ask: Option<Question>,
}

#[derive(Default)]
pub(crate) struct Inbox {
    pub(crate) scope: Scope,
    filter: TextEdit,
    /// The kind of question shown; `None` for every kind.
    kind: Option<String>,
    newest_first: bool,
    /// The workflow whose runs "All runs" shows.
    workflow: Option<String>,
    show_skipped: bool,
    /// The row itself, not its key: one closed elsewhere stays shown where it was.
    picked: Option<Row>,
    /// The person opened a row: a compact window shows it in place of the list.
    pub(crate) opened: bool,
    /// A run a link named, which shows as itself whatever the list holds.
    named: Option<String>,
    /// Decisions, by question, so a draft or an answer is the same in either scope.
    answered: Vec<(Row, String)>,
    pending: BTreeMap<String, String>,
    errors: BTreeMap<String, String>,
    reasons: BTreeMap<String, TextEdit>,
    /// The choice Enter sends, and the question it is for.
    armed: Option<(String, String)>,
    /// The question's run shows in its place, with the decision below.
    run_open: bool,
    /// Picks made by the person, so an answer that lands later knows whether they moved on.
    picks: u64,
}

/// A choice as a question offers it (T3's `readWorkflowQuestion`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice {
    value: String,
    description: Option<String>,
    require_reason: bool,
}

fn choices(q: &Question) -> Vec<Choice> {
    q.choices
        .iter()
        .filter_map(Value::as_str)
        .map(|value| {
            let detail = q.details.iter().find(|d| d["value"] == value);
            Choice {
                value: value.to_owned(),
                description: detail
                    .and_then(|d| d["description"].as_str())
                    .filter(|d| !d.trim().is_empty())
                    .map(str::to_owned),
                require_reason: detail.is_some_and(|d| d["requireReason"] == true),
            }
        })
        .collect()
}

/// One asking of a question: a later one of the same name is another.
fn question_key(q: &Question) -> String {
    format!("{}/{}@{}", q.run_id, q.name, q.asked_at)
}

fn question_rows(runs: &[Run], questions: &[Question]) -> Vec<Row> {
    questions
        .iter()
        .map(|q| Row {
            key: question_key(q),
            run_id: q.run_id.clone(),
            run: runs.iter().find(|r| r.id == q.run_id).cloned(),
            ask: Some(q.clone()),
        })
        .collect()
}

/// Whether `run` is `root` or was started, at any depth, by it.
fn within(runs: &[Run], run: &str, root: &str) -> bool {
    let mut at = run.to_owned();
    for _ in 0..runs.len() + 1 {
        if at == root {
            return true;
        }
        let parent = runs.iter().find(|r| r.id == at);
        match parent.and_then(|r| r.parent_run.clone()) {
            Some(parent) => at = parent,
            None => return false,
        }
    }
    false
}

/// All runs as rows: one per piece of work, with the first question open in it, if any.
fn run_rows(runs: &[Run], questions: &[Question]) -> Vec<Row> {
    runs.iter()
        .filter(|r| {
            r.parent_run
                .as_ref()
                .is_none_or(|p| !runs.iter().any(|x| &x.id == p))
        })
        .map(|r| Row {
            key: format!("run:{}", r.id),
            run_id: r.id.clone(),
            run: Some(r.clone()),
            ask: questions
                .iter()
                .find(|q| q.run_id == r.id)
                .or_else(|| questions.iter().find(|q| within(runs, &q.run_id, &r.id)))
                .cloned(),
        })
        .collect()
}

fn matches_text(row: &Row, words: &str) -> bool {
    let mut hay = String::new();
    if let Some(q) = &row.ask {
        hay.push_str(&q.title);
    }
    if let Some(r) = &row.run {
        for part in [&r.title, &r.workflow].into_iter().chain(&r.tags) {
            hay.push(' ');
            hay.push_str(part);
        }
    }
    let hay = hay.to_lowercase();
    words
        .to_lowercase()
        .split_whitespace()
        .all(|word| hay.contains(word))
}

/// The queue as shown: open rows plus the ones answered this session, which keep their place so
/// the rows around them do not move when one is resolved.
fn queue_of(
    open: Vec<Row>,
    answered: impl Iterator<Item = Row>,
    words: &str,
    kind: Option<&str>,
    newest_first: bool,
) -> Vec<Row> {
    let mut rows = open;
    for row in answered {
        if !rows.iter().any(|r| r.key == row.key) {
            rows.push(row);
        }
    }
    let kind_of = |r: &Row| -> String {
        r.ask
            .as_ref()
            .and_then(|q| q.kind.clone())
            .unwrap_or_default()
    };
    rows.retain(|r| kind.is_none_or(|k| kind_of(r) == k) && matches_text(r, words));
    rows.sort_by(|a, b| {
        let at = |r: &Row| r.ask.as_ref().map_or(0, |q| q.asked_at);
        let order = at(a).cmp(&at(b));
        let order = if newest_first { order.reverse() } else { order };
        order.then_with(|| a.key.cmp(&b.key))
    });
    rows
}

/// Where the selection goes once `from` is resolved: the next open row after it, else the
/// nearest open one before it, else nowhere (the queue is clear).
fn next_open(queue: &[Row], from: &str, is_open: impl Fn(&Row) -> bool) -> Option<Row> {
    let at = queue.iter().position(|r| r.key == from).unwrap_or(0);
    let open = |r: &&Row| r.key != from && is_open(r);
    queue[at.min(queue.len())..]
        .iter()
        .find(open)
        .or_else(|| queue[..at.min(queue.len())].iter().rev().find(open))
        .cloned()
}

/// The row `step` away from `from`, over the rows that are stops; stays put at either end.
fn step_from(
    queue: &[Row],
    from: Option<&str>,
    down: bool,
    is_open: impl Fn(&Row) -> bool,
) -> Option<Row> {
    let rows: Vec<&Row> = queue
        .iter()
        .filter(|r| is_open(r) || Some(r.key.as_str()) == from)
        .collect();
    let at = rows.iter().position(|r| Some(r.key.as_str()) == from);
    let next = match (at, down) {
        (None, true) => 0,
        (None, false) => rows.len().checked_sub(1)?,
        (Some(at), true) => (at + 1).min(rows.len() - 1),
        (Some(at), false) => at.saturating_sub(1),
    };
    rows.get(next).map(|r| (*r).clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mood {
    Input,
    Failed,
    Working,
    Quiet,
    Done,
}

/// T3's `workflowRunState`: what a run is doing, in a word.
fn run_state(run: &Run, asks: bool) -> (String, Mood) {
    if asks {
        return (
            t!(
                "Needs you",
                context = "workflow run status: it waits on a person"
            ),
            Mood::Input,
        );
    }
    let detail = run.detail.as_deref().unwrap_or("");
    match run.status.as_str() {
        "paused" => (t!("Paused", context = "workflow run status"), Mood::Failed),
        "waiting" if run.queued || detail.starts_with("queue ") => (
            t!(
                "Queued",
                context = "workflow run status: it waits for a free place"
            ),
            Mood::Quiet,
        ),
        "waiting" if detail.starts_with("sleep ") || detail.starts_with("wakes ") => {
            (t!("Sleeping", context = "workflow run status"), Mood::Quiet)
        }
        "waiting" if !detail.starts_with("agent ") => {
            (t!("Waiting", context = "workflow run status"), Mood::Quiet)
        }
        "completed" => (t!("Done", context = "workflow run status"), Mood::Done),
        "stopped" => (t!("Stopped", context = "workflow run status"), Mood::Quiet),
        "skipped" => (t!("Skipped", context = "workflow run status"), Mood::Quiet),
        "cancelled" => (
            t!("Cancelled", context = "workflow run status"),
            Mood::Quiet,
        ),
        _ => (
            t!("Working", context = "workflow run status"),
            Mood::Working,
        ),
    }
}

/// T3's `useWorkflowRunPhase`: the step a run is on while it works, else its state, and since
/// when.
fn run_phase(
    run: &Run,
    asks: bool,
    progress: Option<&Progress>,
    now: Millis,
) -> (String, Mood, Millis) {
    let (word, mood) = run_state(run, asks);
    if run.is_ended() {
        return (word, mood, run.ended_at.unwrap_or(run.updated_at));
    }
    let step = progress.filter(|_| mood == Mood::Working);
    let changed = run.updated_at.max(progress.map_or(0, |p| p.since));
    let text = step.map_or(word, |p| p.step.replace(['-', '_'], " "));
    let since = step.map_or(run.updated_at, |p| p.since);
    if mood == Mood::Working && now - changed > QUIET_MS {
        return (
            format!("{text} · {}", t!("may be stalled")),
            Mood::Input,
            since,
        );
    }
    (text, mood, since)
}

impl Mood {
    fn color(self, kit: &Kit) -> Color {
        match self {
            Mood::Input => kit.c.warning.fg,
            Mood::Failed => kit.c.danger.fg,
            Mood::Working => kit.c.info.fg,
            Mood::Quiet => kit.c.text_muted,
            Mood::Done => kit.c.success.fg,
        }
    }

    fn text(self, kit: &Kit) -> Color {
        match self {
            Mood::Input => kit.c.warning.fg,
            Mood::Failed => kit.c.danger.fg,
            Mood::Working => kit.c.text_base,
            Mood::Quiet | Mood::Done => kit.c.text_muted,
        }
    }
}

/// `#12` for an issue or pull request's page, else the host.
fn item_name(url: &str) -> String {
    let bare = url.split_once("://").map_or(url, |(_, rest)| rest);
    let parts: Vec<&str> = bare.trim_end_matches('/').split('/').collect();
    match parts.as_slice() {
        [_, _, _, "issues" | "pull", number] => format!("#{number}"),
        _ => parts.first().map_or(bare, |host| *host).to_owned(),
    }
}

/// What a question links to: the run's subject and the question's own links, each once.
fn links_of(row: &Row) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut add = |label: String, url: &str| {
        if (url.starts_with("https://") || url.starts_with("http://"))
            && !out.iter().any(|(_, u)| u == url)
        {
            out.push((label, url.to_owned()));
        }
    };
    if let Some(subject) = row.run.as_ref().and_then(|r| r.subject.as_ref())
        && let Some(url) = subject["url"].as_str()
    {
        let label = ["title", "label"]
            .iter()
            .filter_map(|k| subject[*k].as_str())
            .find(|l| !l.trim().is_empty())
            .map_or_else(|| item_name(url), str::to_owned);
        add(label, url);
    }
    for link in row.ask.iter().flat_map(|q| &q.links) {
        if let (Some(label), Some(url)) = (link["label"].as_str(), link["url"].as_str()) {
            add(label.to_owned(), url);
        }
    }
    out
}

fn kind_label(q: &Question) -> String {
    q.kind_label
        .clone()
        .or_else(|| q.kind.clone())
        .unwrap_or_else(|| t!("Other", context = "workflow questions that have no kind"))
}

fn ago(at: Millis) -> String {
    crate::diff_sources::relative_ms(at, crate::app::now_ms())
}

impl AppState {
    fn inbox(&self) -> &Inbox {
        &self.workflows.inbox
    }

    fn inbox_mut(&mut self) -> &mut Inbox {
        &mut self.workflows.inbox
    }

    fn inbox_answer(&self, key: &str) -> Option<&str> {
        let found = self.inbox().answered.iter().find(|(r, _)| r.key == key);
        found.map(|(_, choice)| choice.as_str())
    }

    /// A question still to decide here: open on the host and not answered in this session.
    fn inbox_open(&self, row: &Row) -> bool {
        row.ask.as_ref().is_some_and(|q| {
            let key = question_key(q);
            self.inbox_answer(&key).is_none()
                && self
                    .workflows
                    .questions
                    .iter()
                    .any(|x| question_key(x) == key)
        })
    }

    /// Under Needs you the list moves over answered rows; under All runs every run is a stop.
    fn inbox_stop(&self, row: &Row) -> bool {
        self.inbox().scope == Scope::All || self.inbox_open(row)
    }

    pub(crate) fn inbox_queue(&self) -> Vec<Row> {
        let (p, i) = (&self.workflows, self.inbox());
        let words = i.filter.text.trim();
        match i.scope {
            Scope::All => run_rows(&p.runs, &p.questions)
                .into_iter()
                .filter(|r| {
                    let Some(run) = &r.run else { return false };
                    (i.show_skipped || run.status != "skipped")
                        && i.workflow.as_ref().is_none_or(|w| {
                            let mut inside = p.runs.iter().filter(|x| &x.workflow == w);
                            inside.any(|x| within(&p.runs, &x.id, &run.id))
                        })
                        && matches_text(r, words)
                })
                .collect(),
            Scope::NeedsYou => {
                let closed = i
                    .picked
                    .iter()
                    .filter(|r| r.key.starts_with("run:").eq(&false));
                queue_of(
                    question_rows(&p.runs, &p.questions),
                    i.answered.iter().map(|(r, _)| r).chain(closed).cloned(),
                    words,
                    i.kind.as_deref(),
                    i.newest_first,
                )
            }
        }
    }

    /// The row the detail shows: the run a link named, the one picked (the same question or run
    /// in the other scope), else the first stop.
    fn inbox_selected(&self, queue: &[Row]) -> Option<Row> {
        let (p, i) = (&self.workflows, self.inbox());
        if let Some(named) = &i.named {
            return Some(
                run_rows(&p.runs, &p.questions)
                    .into_iter()
                    .find(|r| &r.run_id == named)
                    .unwrap_or_else(|| Row {
                        key: format!("run:{named}"),
                        run_id: named.clone(),
                        run: p.runs.iter().find(|r| &r.id == named).cloned(),
                        ask: p.questions.iter().find(|q| &q.run_id == named).cloned(),
                    }),
            );
        }
        let same = |picked: &Row| {
            let ask = picked.ask.as_ref().map(question_key);
            queue
                .iter()
                .find(|r| r.key == picked.key)
                .or_else(|| {
                    queue.iter().find(|r| {
                        ask.is_some() && r.ask.as_ref().map(question_key) == ask
                            || within(&p.runs, &picked.run_id, &r.run_id)
                    })
                })
                .cloned()
        };
        i.picked
            .as_ref()
            .and_then(same)
            .or_else(|| queue.iter().find(|r| self.inbox_stop(r)).cloned())
    }

    /// Reads the run of the row on show, when that is another than the one read last.
    pub(crate) fn inbox_sync(&mut self) {
        let queue = self.inbox_queue();
        let row = self.inbox_selected(&queue);
        if self.inbox().named.is_none() {
            self.inbox_mut().picked = row.clone();
        }
        let run = row.map(|r| r.ask.map_or(r.run_id, |q| q.run_id));
        if self.workflows.selected != run {
            self.workflow_select(run);
        }
    }

    pub(crate) fn inbox_show_run(&mut self, run: &str) {
        let i = self.inbox_mut();
        i.scope = Scope::All;
        i.named = Some(run.to_owned());
        i.opened = true;
        i.run_open = false;
        self.inbox_sync();
    }

    pub(crate) fn inbox_scope(&mut self, scope: Scope) {
        let i = self.inbox_mut();
        i.scope = scope;
        i.opened = false;
        i.named = None;
        i.run_open = false;
        i.armed = None;
        self.inbox_sync();
    }

    fn inbox_pick(&mut self, row: Option<Row>) {
        let i = self.inbox_mut();
        i.picked = row;
        i.named = None;
        i.armed = None;
        i.run_open = false;
        i.picks += 1;
        self.inbox_sync();
    }

    fn inbox_submit(&mut self, row: &Row, value: &str, tx: &mut Tx) {
        let Some(q) = row.ask.clone().filter(|_| self.inbox_open(row)) else {
            return;
        };
        let key = question_key(&q);
        if self.inbox().pending.contains_key(&key) {
            return;
        }
        let Some(choice) = choices(&q).into_iter().find(|c| c.value == value) else {
            return;
        };
        let i = self.inbox_mut();
        let reason = i
            .reasons
            .get(&key)
            .map_or_else(String::new, |r| r.text.trim().to_owned());
        if choice.require_reason && reason.is_empty() {
            i.armed = Some((key, choice.value));
            tx.focus(REASON_KEY, false);
            return;
        }
        i.armed = None;
        i.errors.remove(&key);
        i.pending.insert(key.clone(), choice.value.clone());
        let picks = i.picks;
        let mut answer = json!({ "choice": choice.value });
        if !reason.is_empty() {
            answer["reason"] = json!(reason);
        }
        let mut listed = row.clone();
        listed.key.clone_from(&key);
        listed.run_id.clone_from(&q.run_id);
        tx.blur();
        self.call_then::<method::WorkflowSignal>(
            Signal {
                run: q.run_id,
                wait: q.name,
                value: answer,
            },
            move |state, done| {
                let i = state.inbox_mut();
                i.pending.remove(&key);
                match done {
                    Err(error) => {
                        i.errors.insert(key, error);
                    }
                    Ok(_) => {
                        i.reasons.remove(&key);
                        i.answered.push((listed, choice.value));
                        // Needs you is worked through, so it moves on unless the person did.
                        if i.scope == Scope::NeedsYou && i.picks == picks {
                            let queue = state.inbox_queue();
                            let next = next_open(&queue, &key, |r| state.inbox_open(r));
                            let i = state.inbox_mut();
                            i.picked = next;
                            i.named = None;
                            i.run_open = false;
                        }
                    }
                }
                state.inbox_sync();
                state.workflows_refresh();
            },
        );
    }

    /// The reason field has the focus.
    fn inbox_typing(&self) -> bool {
        self.inbox().reasons.values().any(|r| r.focused)
    }

    fn inbox_toggle_run(&mut self) {
        let i = self.inbox_mut();
        i.run_open = !i.run_open;
    }

    /// The page's keys: J and K move, a number arms a choice and Enter sends it, so a stray key
    /// never answers.
    pub(crate) fn workflows_key(
        &mut self,
        event: &rune::KeyEvent,
        typing: bool,
        tx: &mut Tx,
    ) -> bool {
        if !self.workflows.open || !self.workflows.enabled || self.workflows.defs.is_some() {
            return false;
        }
        // Elsewhere, such as the sidebar, a letter is that place's own.
        if tx.focused().is_some() && !tx.focus_within("workflows-page") {
            return false;
        }
        let queue = self.inbox_queue();
        let row = self.inbox_selected(&queue);
        // The list of a compact window hides the row the other keys act on.
        let shown = row
            .clone()
            .filter(|_| !self.compact() || self.workflow_detail_open());
        let armed = self.inbox().armed.clone();
        let chord = event.mods.ctrl || event.mods.cmd;
        if chord || event.mods.alt {
            let send = chord && !event.mods.alt && !event.mods.shift;
            if send
                && matches!(event.key, Key::Enter)
                && self.inbox_typing()
                && let (Some(row), Some((_, choice))) = (&shown, armed)
            {
                self.inbox_submit(row, &choice, tx);
                return true;
            }
            return false;
        }
        if typing {
            if (self.inbox_typing() || self.inbox().filter.focused)
                && matches!(event.key, Key::Escape)
            {
                tx.blur();
                return true;
            }
            return false;
        }
        let move_to = |state: &mut AppState, down: bool, tx: &mut Tx| {
            let from = row.as_ref().map(|r| r.key.clone());
            let next = step_from(&queue, from.as_deref(), down, |r| state.inbox_stop(r));
            if let Some(next) = &next {
                tx.scroll_into_view(format!("workflow-row-{}", next.key));
            }
            state.inbox_pick(next);
        };
        match &event.key {
            Key::Escape => {
                let i = self.inbox_mut();
                if i.armed.take().is_none() {
                    if !i.run_open {
                        return false;
                    }
                    i.run_open = false;
                }
            }
            Key::Down => move_to(self, true, tx),
            Key::Up => move_to(self, false, tx),
            // A focused button's own Enter must not answer too.
            Key::Enter if tx.focused().is_none_or(|k| k == "workflows-list") => {
                let (Some(row), Some((_, choice))) = (&shown, armed) else {
                    return false;
                };
                self.inbox_submit(row, &choice, tx);
            }
            Key::Text(key) => match crate::keys::surface_letter(key, tx.physical_key()).as_str() {
                "j" => move_to(self, true, tx),
                "k" => move_to(self, false, tx),
                "/" => tx.focus(FILTER_KEY, false),
                "r" if shown.as_ref().is_some_and(|r| self.inbox_open(r)) => {
                    tx.focus(REASON_KEY, false)
                }
                "o" if shown.as_ref().is_some_and(|r| r.ask.is_some()) => self.inbox_toggle_run(),
                "l" => {
                    let link = shown.as_ref().and_then(|r| links_of(r).into_iter().next());
                    let Some((_, url)) = link else {
                        return false;
                    };
                    self.open_link(&url, false, tx);
                }
                digit => {
                    let picked = digit.parse::<usize>().ok().filter(|n| (1..=9).contains(n));
                    let (Some(n), Some(row)) = (picked, shown.filter(|r| self.inbox_open(r)))
                    else {
                        return false;
                    };
                    let Some(q) = &row.ask else { return false };
                    let key = question_key(q);
                    let Some(choice) = choices(q).into_iter().nth(n - 1) else {
                        return false;
                    };
                    let i = self.inbox_mut();
                    if i.pending.contains_key(&key) {
                        return false;
                    }
                    let bare = i.reasons.get(&key).is_none_or(|r| r.text.trim().is_empty());
                    i.armed = Some((key, choice.value));
                    if choice.require_reason && bare {
                        tx.focus(REASON_KEY, false);
                    } else {
                        tx.blur();
                    }
                }
            },
            _ => return false,
        }
        true
    }
}

// ---- views -------------------------------------------------------------------------------------

fn small(message: impl Into<String>, color: Color, kit: &Kit) -> El {
    text(message.into()).font(kit.ty.small).color(color)
}

/// A key's hint on its button; a compact window has no room for it, and a phone no such key.
fn key_hint(kit: &Kit, keys: &str) -> Option<El> {
    (!narrow()).then(|| kbd(kit, keys))
}

/// T3's `WorkflowsEmpty`.
fn empty(title: String, description: String, kit: &Kit) -> El {
    col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .padding(24.0)
        .child(glyph(&icons::WORKFLOW, 24.0, kit.c.icon_faint))
        .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base))
        .child(
            small(description, kit.c.text_muted, kit)
                .wrap()
                .max_w(440.0),
        )
}

pub(crate) fn workspace(state: &AppState, kit: &Kit) -> El {
    let p = &state.workflows;
    if p.runs.is_empty() && state.inbox().answered.is_empty() && state.inbox().named.is_none() {
        return empty(
            t!("No workflow runs yet"),
            t!(
                "A workflow ties agents, code, schedules and questions to you into one run that survives restarts. Write one under Definitions, or ask an agent to."
            ),
            kit,
        );
    }
    let queue = state.inbox_queue();
    let compact = state.compact();
    if compact && !state.workflow_detail_open() {
        return list(state, &queue, None, kit);
    }
    let selected = state.inbox_selected(&queue);
    let deciding = selected.as_ref().is_some_and(|r| state.inbox_open(r));
    let linked = selected.as_ref().is_some_and(|r| !links_of(r).is_empty());
    let detail = match &selected {
        Some(row) => detail(state, row, kit),
        None if state.inbox().scope == Scope::All => el().grow(1.0),
        None => queue_clear(state, &queue, kit),
    };
    col()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(
            row()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .children((!compact).then(|| list(state, &queue, selected.as_ref(), kit)))
                .child(
                    col()
                        .key("workflows-detail")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .h_full()
                        .child(detail),
                ),
        )
        .children((!compact).then(|| legend(deciding, linked, kit)))
}

/// A picker of the filter row: a native menu whose checked item is the current value.
fn picker(
    key: &'static str,
    label: String,
    help: String,
    options: Vec<(String, String, bool)>,
    kit: &Kit,
    pick: impl Fn(&mut AppState, &str) + Clone + 'static,
) -> El {
    xs_button(key.into(), None, label, Tone::Outline, kit)
        .label(help)
        .h(tap(28.0))
        .child(glyph(&icons::CHEVRON_DOWN, 12.0, kit.c.icon_faint))
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let mut menu = rune::PopupMenu::new();
            for (id, title, on) in &options {
                menu = menu.item(rune::PopupItem::new(id.clone(), title.clone()).checked(*on));
            }
            let pick = pick.clone();
            state.show_menu(
                tx,
                menu,
                key.to_owned(),
                move |state: &mut AppState, picked: Option<&str>, tx: &mut Tx| {
                    if let Some(id) = picked {
                        pick(state, id);
                        state.inbox_sync();
                        tx.blur();
                    }
                },
            );
        })
}

fn filters(state: &AppState, kit: &Kit) -> El {
    let (p, i) = (&state.workflows, state.inbox());
    let all = i.scope == Scope::All;
    let mut bar = flow(row())
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(
            TextInput::new(&i.filter)
                .label(if all {
                    t!("Filter runs")
                } else {
                    t!("Filter questions")
                })
                .placeholder(t!("Filter"))
                .width(None)
                .on_edit(|state: &mut AppState| &mut state.inbox_mut().filter)
                .on_change(|state: &mut AppState, _| state.inbox_sync())
                .build(kit)
                .key(FILTER_KEY)
                .grow(1.0)
                .shrink()
                .min_w(100.0),
        );
    if all {
        let mut names: Vec<&str> = p.runs.iter().map(|r| r.workflow.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        if names.len() < 2 {
            return bar;
        }
        let every = t!("All workflows");
        let mut options = vec![(String::new(), every.clone(), i.workflow.is_none())];
        for name in names {
            let on = i.workflow.as_deref() == Some(name);
            options.push((name.to_owned(), name.to_owned(), on));
        }
        return bar.child(picker(
            "workflow-name-filter",
            i.workflow.clone().unwrap_or(every),
            t!("Workflow", context = "picker that filters runs by workflow"),
            options,
            kit,
            |state, id| {
                state.inbox_mut().workflow = (!id.is_empty()).then(|| id.to_owned());
            },
        ));
    }
    // A kind's id gets a prefix, as a question may have none.
    let mut kinds: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for q in &p.questions {
        if state.inbox_answer(&question_key(q)).is_none() {
            let entry = kinds
                .entry(q.kind.clone().unwrap_or_default())
                .or_insert_with(|| (kind_label(q), 0));
            entry.1 += 1;
        }
    }
    let every = t!("All kinds");
    let current = i.kind.as_ref().map_or_else(
        || every.clone(),
        |k| {
            kinds
                .get(k)
                .map_or_else(|| k.clone(), |(label, _)| label.clone())
        },
    );
    let mut options = vec![("*".to_owned(), every, i.kind.is_none())];
    for (kind, (label, count)) in &kinds {
        options.push((
            format!("k{kind}"),
            format!("{label}  {count}"),
            i.kind.as_ref() == Some(kind),
        ));
    }
    bar = bar.child(picker(
        "workflow-kind-filter",
        current,
        t!("Kind of question"),
        options,
        kit,
        |state, id| state.inbox_mut().kind = id.strip_prefix('k').map(str::to_owned),
    ));
    let (oldest, newest) = (t!("Oldest first"), t!("Newest first"));
    bar.child(picker(
        "workflow-order",
        if i.newest_first {
            newest.clone()
        } else {
            oldest.clone()
        },
        t!("Order"),
        vec![
            ("oldest".to_owned(), oldest, !i.newest_first),
            ("newest".to_owned(), newest, i.newest_first),
        ],
        kit,
        |state, id| state.inbox_mut().newest_first = id == "newest",
    ))
}

fn list(state: &AppState, queue: &[Row], selected: Option<&Row>, kit: &Kit) -> El {
    let (p, i) = (&state.workflows, state.inbox());
    let all = i.scope == Scope::All;
    let is_current = |r: &Row| {
        selected.is_some_and(|s| {
            s.key == r.key
                || s.ask.is_some()
                    && s.ask.as_ref().map(question_key) == r.ask.as_ref().map(question_key)
        })
    };
    let body = if queue.is_empty() {
        let waiting = p
            .questions
            .iter()
            .any(|q| state.inbox_answer(&question_key(q)).is_none());
        let message = if all {
            t!("No run matches the filter.")
        } else if waiting {
            t!("No question matches the filter.")
        } else {
            t!("Nothing waits on you.")
        };
        col()
            .key("workflows-list")
            .focusable(true)
            .w_full()
            .grow(1.0)
            .py(32.0)
            .items_center()
            .child(small(message, kit.c.text_muted, kit))
    } else {
        let mut rows = col().w_full().py(4.0);
        for r in queue {
            rows = rows.child(list_row(state, r, is_current(r), kit));
        }
        col()
            .key("workflows-list")
            .role("listbox")
            .focusable(true)
            .label(if all { t!("Runs") } else { t!("Questions") })
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(rows)
    };
    let waiting = p
        .questions
        .iter()
        .filter(|q| state.inbox_answer(&question_key(q)).is_none())
        .count();
    let mut count = if all {
        format!(
            "{} · {}",
            t!(
                "{count, plural, one {{count} run} other {{count} runs}}",
                count = queue.len()
            ),
            t!("{count} waiting on you", count = waiting)
        )
    } else {
        let shown = queue.iter().filter(|r| state.inbox_open(r)).count();
        t!("{count} waiting", count = shown)
    };
    if !i.answered.is_empty() {
        count = format!(
            "{count} · {}",
            t!("{count} answered", count = i.answered.len())
        );
    }
    let skipped = p
        .runs
        .iter()
        .filter(|r| r.status == "skipped" && r.parent_run.is_none())
        .count();
    let footer = row()
        .w_full()
        .min_h(32.0)
        .px(12.0)
        .py(4.0)
        .gap(12.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        .child(
            small(count, kit.c.text_muted, kit)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children((all && skipped > 0).then(|| {
            Button::new(if i.show_skipped {
                t!("Hide skipped")
            } else {
                t!("Show {count} skipped", count = skipped)
            })
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
            .on_press(|state: &mut AppState| {
                let i = state.inbox_mut();
                i.show_skipped = !i.show_skipped;
                state.inbox_sync();
            })
            .build(kit)
            .key("workflows-skipped")
        }));
    let list = col();
    let list = if narrow() {
        list.w_full().grow(1.0).shrink().min_h(0.0)
    } else {
        list.w(440.0).shrink().min_w(300.0).h_full()
    };
    list.border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
        .child(filters(state, kit))
        .child(body)
        .child(footer)
}

/// T3's `WorkflowRunTrack`: done steps filled, the one it is on ringed.
fn track(run: &Run, mood: Mood, progress: Option<&Progress>, kit: &Kit) -> El {
    let ended = run.is_ended();
    let limit = if ended { TRACK_SLOTS } else { TRACK_SLOTS - 1 };
    let filled = progress.map_or(0, |p| p.done).min(limit);
    let mut dots = row().w(56.0).gap(1.5).center_y().a11y_hidden();
    for slot in 0..TRACK_SLOTS {
        let dot = if !ended && slot == filled {
            el().size(7.0, 7.0).radius(3.5).border(2.0, mood.color(kit))
        } else if slot < filled {
            el().size(5.0, 5.0).radius(2.5).fill(if ended {
                mood.color(kit)
            } else {
                kit.c.text_base.alpha(0.7)
            })
        } else {
            el().size(5.0, 5.0)
                .radius(2.5)
                .border(1.0, kit.c.border_base)
        };
        dots = dots.child(dot);
    }
    dots
}

fn list_row(state: &AppState, r: &Row, current: bool, kit: &Kit) -> El {
    let i = state.inbox();
    let run = r.run.as_ref();
    let key = r.ask.as_ref().map(question_key).unwrap_or_default();
    let answered = state.inbox_answer(&key).map(str::to_owned).or_else(|| {
        (i.scope == Scope::NeedsYou && !state.inbox_open(r)).then(|| t!("Closed elsewhere"))
    });
    let pending = i.pending.get(&key).cloned();
    let asks = state.inbox_open(r);
    let progress = run.and_then(|r| state.workflows.progress.get(&r.id));
    let phase = run.map(|r| run_phase(r, asks, progress, crate::app::now_ms()));
    let title = run
        .map(|r| r.title.clone())
        .or_else(|| r.ask.as_ref().map(|q| q.title.clone()))
        .unwrap_or_else(|| r.run_id.clone());
    let (status, color, since) = match (&answered, &pending, &r.ask) {
        (Some(choice), _, ask) => (
            choice.clone(),
            kit.c.text_muted,
            ask.as_ref().map(|q| q.asked_at),
        ),
        (_, Some(choice), Some(q)) => (choice.clone(), kit.c.text_muted, Some(q.asked_at)),
        (_, _, Some(q)) => (
            kind_label(q),
            if i.errors.contains_key(&key) {
                kit.c.danger.fg
            } else {
                kit.c.warning.fg
            },
            Some(q.asked_at),
        ),
        _ => phase
            .clone()
            .map_or((String::new(), kit.c.text_muted, None), |(w, m, at)| {
                (w, m.text(kit), Some(at))
            }),
    };
    let subject = run
        .and_then(|r| r.subject.as_ref())
        .and_then(|s| s["url"].as_str())
        .unwrap_or("");
    let icon = if answered.is_some() {
        glyph(&icons::CHECK, 14.0, kit.c.success.fg)
    } else if pending.is_some() {
        glyph(&icons::CLOCK, 14.0, kit.c.icon_muted)
    } else if subject.contains("/pull/") || subject.contains("/pulls/") {
        glyph(&icons::GIT_PR, 14.0, kit.c.icon_muted)
    } else if subject.contains("/issues/") {
        glyph(&icons::CIRCLE_DOT, 14.0, kit.c.icon_muted)
    } else {
        glyph(&icons::WORKFLOW, 14.0, kit.c.icon_muted)
    };
    let mut name = text(title.clone())
        .font(kit.ty.ui)
        .color(if answered.is_some() {
            kit.c.text_muted
        } else {
            kit.c.text_base
        })
        .truncate()
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    if answered.is_some() {
        name = name.strike(0, title.len(), None);
    }
    let picked = r.clone();
    row()
        .key(format!("workflow-row-{}", r.key))
        .role("option")
        .label(title)
        .w_full()
        .h(tap(32.0))
        .pl(10.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .border_sides(
            [0.0, 0.0, 0.0, 2.0],
            if current {
                kit.c.border_focus
            } else {
                Color::TRANSPARENT
            },
        )
        .fill(if current {
            kit.c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .hover(kit.c.hover)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            tx.blur();
            state.inbox_mut().opened = true;
            state.inbox_pick(Some(picked.clone()));
        })
        .child(icon)
        .child(name)
        .children(run.filter(|_| !narrow()).map(|run| {
            let mood = phase.as_ref().map_or(Mood::Quiet, |(_, mood, _)| *mood);
            track(run, mood, progress, kit)
        }))
        .child(small(status, color, kit).truncate().w(100.0))
        .child(
            row()
                .w(56.0)
                .justify_end()
                .child(small(since.map(ago).unwrap_or_default(), kit.c.text_muted, kit).nowrap()),
        )
}

fn queue_clear(state: &AppState, queue: &[Row], kit: &Kit) -> El {
    let answered = state.inbox().answered.len();
    let open =
        |q: &&ochre_wire::workflows::Question| state.inbox_answer(&question_key(q)).is_none();
    let waiting = state.workflows.questions.iter().filter(open).count();
    let shown = queue.iter().filter(|r| state.inbox_open(r)).count();
    let hidden = waiting.saturating_sub(shown);
    let mut line = String::new();
    if answered > 0 {
        line = t!("{count} answered in this session. ", count = answered);
    }
    if hidden > 0 {
        line.push_str(&t!(
            "{count, plural, one {{count} more waits outside this filter.} other {{count} more wait outside this filter.}}",
            count = hidden
        ));
    }
    col()
        .key("workflows-clear")
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .child(glyph(&icons::CHECK, 24.0, kit.c.success.fg))
        .child(
            text(if answered == 0 {
                t!("Nothing here waits on you.")
            } else {
                t!("Queue clear.")
            })
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base),
        )
        .child(small(line, kit.c.text_muted, kit))
        .children((hidden > 0).then(|| {
            Button::new(jsx!("Show all"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| {
                    let i = state.inbox_mut();
                    i.filter = TextEdit::default();
                    i.kind = None;
                    state.inbox_sync();
                })
                .build(kit)
                .key("workflows-show-all")
        }))
}

fn detail(state: &AppState, r: &Row, kit: &Kit) -> El {
    let run_of = r.ask.as_ref().map_or(&r.run_id, |q| &q.run_id);
    let view = state
        .workflows
        .view
        .as_deref()
        .filter(|v| &v.run.id == run_of);
    let Some(q) = &r.ask else {
        return run_pane(state, view, None, kit);
    };
    let body = if state.inbox().run_open {
        run_pane(state, view, Some(q), kit)
    } else {
        question_pane(state, r, q, view, kit)
    };
    col()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(body)
        .child(decision(state, r, q, kit))
}

/// The run's feed, with the way back to the decision above it when it stands in for a question.
fn run_pane(state: &AppState, view: Option<&RunView>, ask: Option<&Question>, kit: &Kit) -> El {
    let mut body = col().w_full();
    if let Some(q) = ask {
        let mut line = row().w_full().px(20.0).gap(6.0).center_y().child(small(
            kind_label(q),
            kit.c.warning.fg,
            kit,
        ));
        if view.is_none_or(|v| v.run.title.trim() != q.title.trim()) {
            line = line.child(
                small(q.title.clone(), kit.c.text_base, kit)
                    .truncate()
                    .shrink()
                    .min_w(0.0),
            );
        }
        body = body
            .child(
                row().px(12.0).pt(8.0).pb(2.0).child(
                    xs_button(
                        "workflow-back-to-decision".into(),
                        Some(&icons::ARROW_LEFT),
                        jsx!("Back to decision"),
                        Tone::Outline,
                        kit,
                    )
                    .border(1.0, Color::TRANSPARENT)
                    .children(key_hint(kit, "Esc"))
                    .on_press(|state: &mut AppState| state.inbox_toggle_run()),
                ),
            )
            .child(line.child(small(
                format!("· {}", t!("asked {time}", time = ago(q.asked_at))),
                kit.c.text_muted,
                kit,
            )));
    }
    body = body.child(match view {
        Some(view) => crate::workflows_ui::feed(state, view, kit),
        None => row()
            .padding(16.0)
            .child(small(t!("Loading the run…"), kit.c.text_muted, kit)),
    });
    col()
        .key("workflows-feed")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(body)
}

fn question_pane(state: &AppState, r: &Row, q: &Question, view: Option<&RunView>, kit: &Kit) -> El {
    let title = r
        .run
        .as_ref()
        .map_or_else(|| q.run_title.clone(), |r| r.title.clone());
    let mut links = row().w_full().gap(6.0).center_y().flex_wrap();
    let all_links = links_of(r);
    for (at, (label, url)) in all_links.iter().enumerate() {
        let url = url.clone();
        links = links.child(
            row()
                .key(format!("workflow-link-{at}"))
                .role("link")
                .label(label.clone())
                .focusable(true)
                .gap(4.0)
                .px(4.0)
                .min_h(tap(0.0))
                .center_y()
                .radius(kit.radius.sm)
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_link(&url, false, tx);
                })
                .child(small(label.clone(), kit.c.text_muted, kit))
                .child(glyph(&icons::EXTERNAL_LINK, 12.0, kit.c.icon_muted))
                .children((at == 0).then(|| key_hint(kit, "L")).flatten()),
        );
    }
    let header = row()
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .wrap(),
                )
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(small(kind_label(q), kit.c.text_base.alpha(0.8), kit))
                        .child(small(q.workflow.clone(), kit.c.text_muted, kit))
                        .child(small(
                            t!("asked {time}", time = ago(q.asked_at)),
                            kit.c.text_muted,
                            kit,
                        )),
                )
                .children((!all_links.is_empty()).then_some(links)),
        )
        .child(
            xs_button(
                "workflow-open-run".into(),
                Some(&icons::WORKFLOW),
                jsx!("Open run"),
                Tone::Outline,
                kit,
            )
            .border(1.0, Color::TRANSPARENT)
            .children(key_hint(kit, "O"))
            .on_press(|state: &mut AppState| state.inbox_toggle_run()),
        );
    let mut body = col()
        .w_full()
        .max_w(640.0)
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .child(
            text(q.title.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap(),
        );
    let markdown = q.data.as_ref().and_then(|d| d["body"].as_str());
    if let Some(markdown) = markdown.filter(|m| !m.trim().is_empty()) {
        body = body.child(crate::pr_tabs::markdown_pub(markdown, kit));
    }
    body = body.children(view.and_then(|v| evidence(v, kit)));
    let _ = state;
    col()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(header)
        .child(
            col()
                .key("workflows-question")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        )
}

/// What the run did before it asked, one line per step: enough to decide without opening it.
fn evidence(view: &RunView, kit: &Kit) -> Option<El> {
    let steps: Vec<_> = view.steps.iter().filter(|s| s.kind != "ask").collect();
    if steps.is_empty() {
        return None;
    }
    let mut rows = col()
        .w_full()
        .mt(8.0)
        .pt(12.0)
        .gap(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        .child(small(jsx!("What the run did"), kit.c.text_muted, kit));
    for step in steps {
        let failed = step.status == "failed";
        let said = step
            .error
            .clone()
            .or_else(|| step.result.as_ref().map(crate::workflows_ui::short))
            .filter(|s| !s.is_empty() && s != "null")
            .unwrap_or_else(|| step.status.clone());
        rows = rows.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    small(
                        step.name.clone(),
                        if failed {
                            kit.c.danger.fg
                        } else {
                            kit.c.text_base
                        },
                        kit,
                    )
                    .truncate()
                    .w(110.0),
                )
                .child(
                    small(said, kit.c.text_muted, kit)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                ),
        );
    }
    Some(rows)
}

/// The choices, the reason that goes with them, and what is sent when.
fn decision(state: &AppState, r: &Row, q: &Question, kit: &Kit) -> El {
    let i = state.inbox();
    let key = question_key(q);
    let pane = col()
        .key("workflow-decision")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .fill(kit.c.layer_01)
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted);
    if let Some(choice) = state.inbox_answer(&key) {
        return pane.child(
            row()
                .gap(8.0)
                .center_y()
                .child(glyph(&icons::CHECK, 16.0, kit.c.success.fg))
                .child(
                    text(t!(
                        "Answered {choice}. The run goes on without you.",
                        choice = choice
                    ))
                    .font(kit.ty.ui)
                    .color(kit.c.text_base),
                ),
        );
    }
    if !state.inbox_open(r) {
        return pane.child(
            text(jsx!(
                "This question was closed somewhere else, so nothing here can answer it. Press J for the next one."
            ))
            .font(kit.ty.ui)
            .color(kit.c.text_muted)
            .wrap(),
        );
    }
    let pending = i.pending.get(&key);
    let armed = i
        .armed
        .as_ref()
        .filter(|(k, _)| *k == key)
        .map(|(_, choice)| choice.as_str());
    let offered = choices(q);
    let mut grid = row().w_full().gap(8.0).flex_wrap();
    for (at, choice) in offered.iter().enumerate() {
        let on = armed == Some(choice.value.as_str());
        let (row_of, value) = (r.clone(), choice.value.clone());
        let mut button = col()
            .key(format!("workflow-choice-{}", choice.value))
            .role("button")
            .label(choice.value.clone())
            .focusable(pending.is_none())
            .grow(1.0)
            .min_w(176.0)
            .min_h(tap(0.0))
            .justify_center()
            .px(10.0)
            .py(8.0)
            .gap(2.0)
            .radius(kit.radius.lg)
            .border(
                1.0,
                if on {
                    kit.c.border_focus
                } else {
                    kit.c.border_base
                },
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .children(key_hint(kit, &(at + 1).to_string()))
                    .child(
                        text(choice.value.clone())
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base)
                            .truncate()
                            .shrink()
                            .min_w(0.0),
                    ),
            )
            .children(
                choice
                    .description
                    .as_ref()
                    .map(|d| small(d.clone(), kit.c.text_muted, kit).wrap().max_lines(2)),
            );
        button = if pending.is_some() {
            button.opacity(0.6)
        } else {
            button
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.inbox_submit(&row_of, &value, tx)
                })
        };
        grid = grid.child(button);
    }
    let blank = TextEdit::default();
    let reason = i.reasons.get(&key).unwrap_or(&blank);
    let edited = key.clone();
    let field = TextArea::new(reason)
        .label(t!("Reason for {title}", title = q.title.as_str()))
        .placeholder(t!("Reason (r). Goes with whichever answer you pick."))
        .width(None)
        .auto_grow(2, 5)
        .on_edit(move |state: &mut AppState| {
            state.inbox_mut().reasons.entry(edited.clone()).or_default()
        })
        .build(kit)
        .key(REASON_KEY);
    let muted = kit.c.text_muted;
    let mut line = row().w_full().min_h(20.0).gap(8.0).center_y();
    if let Some(choice) = pending {
        line = line.child(small(t!("Sending {choice}…", choice = choice), muted, kit));
    } else if let Some(error) = i.errors.get(&key) {
        line = line.child(
            small(
                t!(
                    "Not answered: {error}. Nothing changed; try again.",
                    error = error.trim_end_matches('.')
                ),
                kit.c.danger.fg,
                kit,
            )
            .wrap(),
        );
    } else if let Some(choice) = armed {
        let needs = reason.text.trim().is_empty()
            && offered
                .iter()
                .any(|c| c.value == choice && c.require_reason);
        line = line
            .child(small(
                if needs {
                    t!(
                        "{choice} needs a reason. Write it, then press",
                        choice = choice
                    )
                } else {
                    t!("Answer {choice}? Press", choice = choice)
                },
                kit.c.text_base,
                kit,
            ))
            .child(kbd(
                kit,
                if narrow() {
                    choice
                } else if needs || reason.focused {
                    "Ctrl Enter"
                } else {
                    "Enter"
                },
            ))
            .child(
                xs_button(
                    "workflow-disarm".into(),
                    None,
                    t!("Cancel"),
                    Tone::Outline,
                    kit,
                )
                .border(1.0, Color::TRANSPARENT)
                .children(key_hint(kit, "Esc"))
                .on_press(|state: &mut AppState| state.inbox_mut().armed = None),
            );
    } else if !narrow() {
        line = line.child(small(
            jsx!("Pick with a number, then confirm with Enter, or click a choice."),
            muted,
            kit,
        ));
    }
    pane.child(grid).child(field).child(line)
}

/// The keys that work on the page.
fn legend(deciding: bool, linked: bool, kit: &Kit) -> El {
    let mut bar = row()
        .key("workflows-keys")
        .label(t!("Keyboard shortcuts"))
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(16.0)
        .center_y()
        .flex_wrap()
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted);
    let mut hint = |keys: &[&str], label: String| {
        let mut one = row().gap(4.0).center_y();
        for key in keys {
            one = one.child(kbd(kit, key));
        }
        let hint = one.child(small(label, kit.c.text_muted, kit));
        bar = std::mem::replace(&mut bar, el()).child(hint);
    };
    hint(&["J", "K"], jsx!("move"));
    if deciding {
        hint(&["1–9"], jsx!("pick a choice"));
        hint(&["Enter"], jsx!("confirm"));
        hint(&["Esc"], jsx!("cancel"));
    }
    if linked {
        hint(&["L"], jsx!("open linked item"));
    }
    if deciding {
        hint(&["R"], jsx!("reason"));
        hint(&["O"], jsx!("open run"));
    }
    hint(&["/"], jsx!("filter"));
    bar
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: &str, title: &str, status: &str, parent: Option<&str>) -> Run {
        serde_json::from_value(json!({
            "id": id, "workflow": "flow", "version": 1, "key": null, "status": status,
            "detail": null, "title": title, "tags": ["nightly"], "subject": null, "payload": null,
            "parentRun": parent, "parentStep": null, "trigger": null, "createdAt": 0,
            "endedAt": null, "endReason": null, "result": null, "error": null, "held": false,
            "resumeAttempt": 0, "resumeAt": null, "needsDrive": false, "endState": null,
            "endAttempts": 0, "endAt": null, "updatedAt": 0, "queued": false,
        }))
        .expect("a run")
    }

    fn ask(run: &str, name: &str, at: Millis) -> Question {
        Question {
            run_id: run.into(),
            run_title: run.into(),
            workflow: "flow".into(),
            name: name.into(),
            title: format!("{name}?"),
            choices: vec![json!("Yes"), json!("No")],
            kind: Some("triage".into()),
            kind_label: None,
            data: None,
            links: vec![],
            details: vec![json!({ "value": "No", "requireReason": true })],
            asked_at: at,
            timeout_at: None,
        }
    }

    fn keys(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.key.as_str()).collect()
    }

    #[test]
    fn an_answered_row_keeps_its_place_and_the_pick_moves_on() {
        let runs = [run("a", "Alpha", "waiting", None)];
        let open = |names: &[(&str, Millis)]| {
            let asked: Vec<Question> = names.iter().map(|(n, at)| ask("a", n, *at)).collect();
            question_rows(&runs, &asked)
        };
        let answered = open(&[("two", 2)]);
        let queue = queue_of(
            open(&[("three", 3), ("one", 1)]),
            answered.into_iter(),
            "",
            None,
            false,
        );
        assert_eq!(keys(&queue), ["a/one@1", "a/two@2", "a/three@3"]);
        let is_open = |r: &Row| !r.key.contains("two");
        let next = |from: &str| next_open(&queue, from, is_open).map(|r| r.key);
        assert_eq!(next("a/two@2").as_deref(), Some("a/three@3"));
        assert_eq!(next("a/three@3").as_deref(), Some("a/one@1"));
        assert!(next_open(&queue[1..2], "a/two@2", is_open).is_none());
        // J and K skip the answered row and stop at the ends.
        let step = |from: Option<&str>, down| step_from(&queue, from, down, is_open).map(|r| r.key);
        assert_eq!(step(Some("a/one@1"), true).as_deref(), Some("a/three@3"));
        assert_eq!(step(Some("a/three@3"), true).as_deref(), Some("a/three@3"));
        assert_eq!(step(None, false).as_deref(), Some("a/three@3"));
        assert_eq!(step_from(&[], None, false, is_open).map(|r| r.key), None);
        assert_eq!(step_from(&[], None, true, is_open).map(|r| r.key), None);
        let newest = queue_of(
            open(&[("one", 1), ("two", 2)]),
            std::iter::empty(),
            "",
            None,
            true,
        );
        assert_eq!(keys(&newest), ["a/two@2", "a/one@1"]);
        let none = queue_of(
            open(&[("one", 1)]),
            std::iter::empty(),
            "",
            Some("other"),
            false,
        );
        assert!(none.is_empty());
    }

    #[test]
    fn a_childs_question_is_on_the_row_of_the_whole_work() {
        let runs = [
            run("top", "Top", "waiting", None),
            run("kid", "Kid", "waiting", Some("top")),
            run("lost", "Lost", "waiting", Some("gone")),
        ];
        let rows = run_rows(&runs, &[ask("kid", "ok", 1)]);
        assert_eq!(keys(&rows), ["run:top", "run:lost"]);
        assert_eq!(rows[0].ask.as_ref().map(|q| q.name.as_str()), Some("ok"));
        assert!(rows[1].ask.is_none());
        assert!(matches_text(&rows[0], "NIGHTLY top"));
        assert!(!matches_text(&rows[0], "top missing"));
    }

    #[test]
    fn a_run_says_its_step_and_when_it_went_quiet() {
        let mut r = run("a", "Alpha", "running", None);
        r.updated_at = 1_000;
        let on = Progress {
            done: 2,
            step: "open-pull_request".into(),
            since: 2_000,
        };
        let phase = |now| run_phase(&r, false, Some(&on), now);
        assert_eq!(
            phase(3_000),
            ("open pull request".into(), Mood::Working, 2_000)
        );
        let (word, mood, _) = phase(2_001 + QUIET_MS);
        assert_eq!(
            (word.as_str(), mood),
            ("open pull request · may be stalled", Mood::Input)
        );
        assert_eq!(run_phase(&r, true, None, 3_000).0, "Needs you");
    }

    #[test]
    fn a_choice_knows_whether_it_needs_a_reason() {
        let offered = choices(&ask("a", "ok", 1));
        assert!(!offered[0].require_reason && offered[1].require_reason);
    }
}
