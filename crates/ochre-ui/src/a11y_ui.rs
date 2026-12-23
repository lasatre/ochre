//! T3's screen reader support for the open thread (`ThreadActivityAnnouncer`, the window title
//! of `startDocumentTitle`): what a screen reader hears when a turn starts, needs you and ends,
//! the messages the agent wrote before its last one, and each step; and a window title that
//! leads with the thread's status.

use ochre_core::time::Instant;
use std::collections::BTreeSet;
use std::time::Duration;

use ochre_core::{ItemId, ItemKind, ThreadActivity, ThreadId, TurnStatus};
use ochre_i18n::t;
use ochre_wire::settings::ScreenReaderAnnouncements as Level;
use rune::{LiveRegion, Tx};

use crate::app::AppState;

/// T3's `ACTIVITY_GAP_MS`: a step waits this long after something was said.
const ACTIVITY_GAP: Duration = Duration::from_secs(2);
/// T3's `MESSAGE_MAX_LENGTH`: nobody listens to more through a live region.
const MESSAGE_MAX: usize = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Idle,
    Working,
    Approval,
    Input,
}

#[derive(Default)]
pub(crate) struct Announcer {
    thread: Option<ThreadId>,
    status: Option<Status>,
    said: BTreeSet<ItemId>,
    step: Option<ItemId>,
    quiet_until: Option<Instant>,
    title: String,
}

fn status_text(status: Status) -> Option<String> {
    Some(match status {
        Status::Working => t!("Working"),
        Status::Approval => t!("Needs approval"),
        Status::Input => t!("Needs your input"),
        Status::Idle => return None,
    })
}

/// A message as it is read: one line, cut at T3's length.
fn spoken(markdown: &str) -> String {
    let flat: String = markdown
        .chars()
        .filter(|c| !matches!(c, '`' | '*' | '#' | '_'))
        .map(|c| if c == '\n' { ' ' } else { c })
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(MESSAGE_MAX) {
        Some((end, _)) => format!("{}\u{2026}", flat[..end].trim_end()),
        None => flat,
    }
}

impl AppState {
    /// Sets the window title, and has a screen reader say what changed in the open thread.
    pub(crate) fn a11y_tick(&mut self, tx: &mut Tx) -> bool {
        let level = self.settings.screen_reader_announcements;
        let view = self.thread.as_ref();
        let status = view.map(|v| {
            let s = &v.summary;
            match s.activity {
                ThreadActivity::WaitingOnRequest if s.pending_questions > 0 => Status::Input,
                ThreadActivity::WaitingOnRequest => Status::Approval,
                ThreadActivity::Running => Status::Working,
                ThreadActivity::Idle => Status::Idle,
            }
        });
        // The window title: `project / thread`, or with the screen reader title the status first.
        let project = view
            .and_then(|v| {
                self.projects
                    .iter()
                    .find(|p| p.id == v.summary.thread.project_id)
            })
            .map(|p| p.name.trim().to_owned())
            .unwrap_or_default();
        let thread = view
            .map(|v| v.summary.thread.title.trim().to_owned())
            .unwrap_or_default();
        let spoken_status = status
            .filter(|_| self.settings.screen_reader_window_title)
            .and_then(status_text);
        let title = match (thread.is_empty(), spoken_status) {
            (true, Some(status)) => format!("{status}: Ochre"),
            (true, None) => "Ochre".to_owned(),
            (false, status) if self.settings.screen_reader_window_title => {
                let context = if project.is_empty() {
                    thread
                } else {
                    format!("{thread} - {project}")
                };
                match status {
                    Some(status) => format!("{status}: {context}"),
                    None => context,
                }
            }
            (false, _) if project.is_empty() => thread,
            (false, _) => format!("{project} / {thread}"),
        };
        // A share shows the taskbar and the title bar too.
        let title = match self.settings.broadcast_mode {
            true => crate::broadcast::APP.to_owned(),
            false => title,
        };
        if self.extra.a11y.title != title {
            tx.set_title(title.clone());
            self.extra.a11y.title = title;
        }

        let Some(view) = self.thread.as_ref() else {
            self.extra.a11y.thread = None;
            return false;
        };
        let id = view.summary.thread.id.clone();
        let latest = view.turns.last();
        let turn_items: Vec<_> = latest
            .map(|t| view.items.iter().filter(|i| i.turn_id == t.id).collect())
            .unwrap_or_default();
        // A message is finished once the agent went on to work; a turn's closing reply never is.
        let finished: Vec<(ItemId, String)> = turn_items
            .iter()
            .enumerate()
            .filter_map(|(at, item)| match &item.kind {
                ItemKind::AssistantText { text }
                    if turn_items[at + 1..]
                        .iter()
                        .any(|later| crate::work_log::kind(later).is_some()) =>
                {
                    Some((item.id.clone(), text.clone()))
                }
                _ => None,
            })
            .collect();
        let a = &mut self.extra.a11y;
        let status = status.unwrap_or(Status::Idle);
        if a.thread.as_ref() != Some(&id) {
            // The first look at a thread is a silent baseline: nothing that happened is replayed.
            a.thread = Some(id);
            a.status = Some(status);
            a.said = turn_items
                .iter()
                .filter(|i| matches!(i.kind, ItemKind::AssistantText { .. }))
                .map(|i| i.id.clone())
                .collect();
            a.step = turn_items.last().map(|i| i.id.clone());
            return false;
        }
        let mut lines: Vec<String> = Vec::new();
        let previous = a.status.replace(status).unwrap_or(Status::Idle);
        if level != Level::Status {
            for (item, text) in &finished {
                if a.said.insert(item.clone()) {
                    let text = spoken(text);
                    if !text.is_empty() {
                        lines.push(text);
                    }
                }
            }
        }
        if previous != status {
            let announcement = match (previous, status) {
                (Status::Idle, Status::Working) => status_text(Status::Working),
                (_, Status::Approval) => status_text(Status::Approval),
                (_, Status::Input) => status_text(Status::Input),
                (_, Status::Idle) => match latest.map(|t| &t.status) {
                    Some(TurnStatus::Completed) => Some(t!("Done")),
                    Some(TurnStatus::Failed { .. }) => Some(t!("Failed")),
                    Some(TurnStatus::Interrupted) => Some(t!("Stopped")),
                    _ => None,
                },
                _ => None,
            };
            lines.extend(announcement);
        }
        let now = Instant::now();
        // A step waits its turn behind what was just said.
        if level == Level::Everything
            && lines.is_empty()
            && status == Status::Working
            && a.quiet_until.is_none_or(|until| now >= until)
            && let Some(item) = turn_items
                .iter()
                .rev()
                .find(|i| crate::work_log::kind(i).is_some())
            && a.step.as_ref() != Some(&item.id)
        {
            a.step = Some(item.id.clone());
            lines.push(crate::work_log::label(item));
        }
        if lines.is_empty() {
            return false;
        }
        a.quiet_until = Some(now + ACTIVITY_GAP);
        let text = lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                if i + 1 == lines.len() || line.ends_with(['.', '!', '?', ':', '\u{2026}']) {
                    line.clone()
                } else {
                    format!("{line}.")
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        tx.announce(text, LiveRegion::Polite);
        true
    }
}
