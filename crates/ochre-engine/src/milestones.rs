//! T3's milestones (`apps/server/src/milestones`): the coarse state changes worth telling an
//! outside client about, kept only in memory. Outside clients read them as MCP events
//! (SEP-3415, `ochre-mcp`'s `events`).
//!
//! Ochre has no guest shares or workflows yet, so it derives T3's thread milestones
//! (`thread.run_settled`, `thread.needs_input`, `thread.input_resolved`) and `pr.watch_wake`.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use ochre_core::{Event, RequestDecision, RequestKind, TurnStatus};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::{Ochre, Update};

// Enough for a client that was away for a while to catch up; older news is in the stores.
const KEPT: usize = 1_000;
// Ids outlive the events they name, so a late repeat of an evicted milestone is still one.
const IDS_KEPT: usize = 4 * KEPT;
// A subscriber this far behind loses its oldest milestones, not the server's memory.
const SUBSCRIBER_BACKLOG: usize = 256;

pub const THREAD_TYPES: [(&str, &str); 4] = [
    (
        "thread.run_settled",
        "A thread's turn ended: completed, failed, interrupted or cancelled.",
    ),
    (
        "thread.needs_input",
        "An agent waits on a person to answer a question or approve an action.",
    ),
    (
        "thread.input_resolved",
        "A question or approval an agent waited on was answered, or lapsed.",
    ),
    (
        "pr.watch_wake",
        "A watched pull request changed and woke its thread.",
    ),
];

#[derive(Clone, Debug)]
pub struct Entry {
    pub seq: u64,
    pub event: Arc<Value>,
}

/// T3's `MilestoneFilter`: each given list must contain the event's value.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub types: Option<Vec<String>>,
    pub project_ids: Option<Vec<String>>,
    pub thread_ids: Option<Vec<String>>,
    pub workflow_run_ids: Option<Vec<String>>,
    pub include_subagent_children: bool,
}

impl Filter {
    pub fn matches(&self, e: &Value) -> bool {
        let has = |list: &Option<Vec<String>>, field: &str| {
            list.as_ref()
                .is_none_or(|l| e[field].as_str().is_some_and(|v| l.iter().any(|x| x == v)))
        };
        (self.include_subagent_children || e["isSubagentChild"] != true)
            && has(&self.types, "type")
            && has(&self.project_ids, "projectId")
            && has(&self.thread_ids, "threadId")
            && has(&self.workflow_run_ids, "workflowRunId")
    }
}

pub struct Page {
    /// Each milestone with the cursor that reads on after it.
    pub events: Vec<(Arc<Value>, String)>,
    pub cursor: String,
    pub truncated: bool,
    pub has_more: bool,
}

/// What a follower reads: a milestone, a position passed without one, or a gap.
#[derive(Clone, Debug)]
pub enum FollowItem {
    Milestone(Arc<Value>, String),
    Position(String),
    Gap(String),
}

struct Kept {
    kept: VecDeque<Entry>,
    seen: VecDeque<String>,
    seen_set: HashSet<String>,
    seq: u64,
}

pub struct Hub {
    // Sequence numbers restart with Ochre; the epoch tells an old cursor from a new one.
    epoch: String,
    started_ms: i64,
    kept: Mutex<Kept>,
    tx: broadcast::Sender<Entry>,
}

fn base36(mut n: u64) -> String {
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = vec![];
    loop {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8_lossy(&out).into_owned()
}

pub fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl Hub {
    pub fn new(now_ms: i64) -> Self {
        Self {
            epoch: base36(now_ms.max(0) as u64),
            started_ms: now_ms,
            kept: Mutex::new(Kept {
                kept: VecDeque::new(),
                seen: VecDeque::new(),
                seen_set: HashSet::new(),
                seq: 0,
            }),
            tx: broadcast::channel(SUBSCRIBER_BACKLOG).0,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cursor_at(&self, seq: u64) -> String {
        format!("{}.{seq}", self.epoch)
    }

    fn seq_of(&self, cursor: &str, current: u64) -> Option<u64> {
        let (epoch, at) = cursor.split_once('.')?;
        let at: u64 = at.parse().ok()?;
        (epoch == self.epoch && at <= current).then_some(at)
    }

    /// Publishing an id seen before does nothing, so the feeder may repeat itself.
    pub fn publish(&self, event: Value) {
        let Some(id) = event["id"].as_str().map(str::to_owned) else {
            return;
        };
        let entry = {
            let mut k = self.lock();
            if !k.seen_set.insert(id.clone()) {
                return;
            }
            k.seen.push_back(id);
            if k.seen.len() > IDS_KEPT
                && let Some(old) = k.seen.pop_front()
            {
                k.seen_set.remove(&old);
            }
            k.seq += 1;
            let entry = Entry {
                seq: k.seq,
                event: Arc::new(event),
            };
            k.kept.push_back(entry.clone());
            if k.kept.len() > KEPT {
                k.kept.pop_front();
            }
            entry
        };
        let _ = self.tx.send(entry);
    }

    /// The kept milestones after the cursor, and whether some after it were skipped. `None`
    /// starts from now; a cursor from before a restart or no longer kept starts at the oldest.
    fn after(
        &self,
        k: &Kept,
        cursor: Option<&str>,
        max_age_ms: Option<u64>,
        now_ms: i64,
    ) -> (Vec<Entry>, bool) {
        let Some(cursor) = cursor else {
            return (vec![], false);
        };
        let from = self.seq_of(cursor, k.seq);
        let oldest = k.kept.front().map_or(k.seq + 1, |e| e.seq);
        let mut entries: Vec<Entry> = k
            .kept
            .iter()
            .filter(|e| from.is_none_or(|f| e.seq > f))
            .cloned()
            .collect();
        let mut truncated = from.is_none_or(|f| f + 1 < oldest);
        if let Some(age) = max_age_ms {
            // Kept in publication order, which `occurredAt` need not follow.
            let floor = now_ms - age as i64;
            let before = entries.len();
            entries.retain(|e| {
                e.event["occurredAt"]
                    .as_str()
                    .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                    .is_none_or(|t| t.timestamp_millis() >= floor)
            });
            truncated |= entries.len() < before;
        }
        (entries, truncated)
    }

    /// Matching milestones after a cursor, at most `limit`. The cursor reads on after the last
    /// one returned when `has_more`, otherwise from now.
    pub fn read(
        &self,
        cursor: Option<&str>,
        max_age_ms: Option<u64>,
        filter: &Filter,
        limit: usize,
        now_ms: i64,
    ) -> Page {
        let k = self.lock();
        let (entries, truncated) = self.after(&k, cursor, max_age_ms, now_ms);
        let matching: Vec<&Entry> = entries
            .iter()
            .filter(|e| filter.matches(&e.event))
            .collect();
        let take = limit.max(1).min(matching.len());
        let has_more = take < matching.len();
        let events: Vec<(Arc<Value>, String)> = matching[..take]
            .iter()
            .map(|e| (e.event.clone(), self.cursor_at(e.seq)))
            .collect();
        let cursor = if has_more {
            self.cursor_at(matching[take - 1].seq)
        } else {
            self.cursor_at(k.seq)
        };
        Page {
            events,
            cursor,
            truncated,
            has_more,
        }
    }

    /// The milestones `read` would return, then live ones, each once.
    pub fn follow(
        &self,
        cursor: Option<&str>,
        max_age_ms: Option<u64>,
        filter: Filter,
        now_ms: i64,
    ) -> Follow {
        // Subscribed before reading the buffer, so nothing published in between is lost.
        let rx = self.tx.subscribe();
        let caught = self.read(cursor, max_age_ms, &filter, KEPT, now_ms);
        let current = self.lock().seq;
        let last = self.seq_of(&caught.cursor, current).unwrap_or(current);
        let start = match caught.events.first() {
            Some((_, c)) => self.cursor_at(self.seq_of(c, current).unwrap_or(1) - 1),
            None => caught.cursor.clone(),
        };
        let mut replay: VecDeque<FollowItem> = caught
            .events
            .iter()
            .map(|(e, c)| FollowItem::Milestone(e.clone(), c.clone()))
            .collect();
        // Replay checked past its last match; told after it, so no client skips a replayed one.
        if caught
            .events
            .last()
            .is_some_and(|(_, c)| c != &caught.cursor)
        {
            replay.push_back(FollowItem::Position(caught.cursor.clone()));
        }
        Follow {
            cursor: start,
            truncated: caught.truncated,
            replay,
            rx,
            last,
            filter,
            epoch: self.epoch.clone(),
        }
    }
}

pub struct Follow {
    /// The position before the first replayed milestone.
    pub cursor: String,
    pub truncated: bool,
    replay: VecDeque<FollowItem>,
    rx: broadcast::Receiver<Entry>,
    last: u64,
    filter: Filter,
    epoch: String,
}

impl Follow {
    /// The next item; `None` once Ochre stops.
    pub async fn next(&mut self) -> Option<FollowItem> {
        if let Some(item) = self.replay.pop_front() {
            return Some(item);
        }
        loop {
            let entry = match self.rx.recv().await {
                Ok(e) => e,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            };
            if entry.seq <= self.last {
                continue;
            }
            // A follower that fell behind the backlog lost the milestones in between.
            let gap = entry.seq > self.last + 1;
            self.last = entry.seq;
            let at = |seq: u64| format!("{}.{seq}", self.epoch);
            let item = if self.filter.matches(&entry.event) {
                FollowItem::Milestone(entry.event.clone(), at(entry.seq))
            } else {
                FollowItem::Position(at(entry.seq))
            };
            if gap {
                self.replay.push_back(item);
                return Some(FollowItem::Gap(at(entry.seq - 1)));
            }
            return Some(item);
        }
    }
}

/// Turns committed events into milestones. A record changed again after a restart is not news
/// unless its change is from after Ochre started.
pub(crate) async fn run(ochre: Ochre) {
    let hub = ochre.milestones();
    let mut rx = ochre.subscribe();
    loop {
        let events = match rx.recv().await {
            Ok(Update::Committed(events)) => events,
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        for e in events.iter() {
            for m in derive(&ochre, e, hub.started_ms) {
                hub.publish(m);
            }
        }
    }
}

fn derive(ochre: &Ochre, e: &Event, since: i64) -> Vec<Value> {
    let envelope = |id: String, thread_id: &ochre_core::ThreadId, at: i64, actor: Value| {
        ochre.read(|s| {
            let t = s.threads.get(thread_id)?;
            Some(json!({
                "id": id,
                "occurredAt": iso(at),
                "projectId": t.project_id,
                "threadId": t.id,
                "parentThreadId": t
                    .delegated_from
                    .as_ref()
                    .map(|d| d.parent_thread_id.clone())
                    .or_else(|| t.provider_subagent.as_ref().map(|p| p.parent_thread_id.clone()))
                    .or_else(|| t.forked_from.clone()),
                "actor": actor,
                // Muted unless asked for, as T3's subagent children.
                "isSubagentChild": t.delegated_from.is_some() || t.provider_subagent.is_some(),
            }))
        })
    };
    let mut out = vec![];
    match e {
        Event::TurnUpserted { turn }
            if turn.status == TurnStatus::Queued
                && turn.started_at.is_none()
                && turn.created_at >= since
                && turn.notification.is_some() =>
        {
            let Some(n) = &turn.notification else {
                return out;
            };
            if let Some(mut m) = envelope(
                format!("pr.watch_wake:{}", turn.id),
                &turn.thread_id,
                turn.created_at,
                json!({ "type": "system", "label": "pull request watch" }),
            ) {
                m["type"] = json!("pr.watch_wake");
                m["pullRequests"] = json!(
                    n.pull_requests
                        .iter()
                        .map(|p| json!({ "host": p.host, "repository": p.repository, "number": p.number }))
                        .collect::<Vec<_>>()
                );
                m["outcome"] = json!(n.outcome);
                m["summary"] = json!(n.summary);
                m["watchEnded"] = json!(n.pull_requests.iter().any(|p| p.watch_ended));
                out.push(m);
            }
        }
        Event::TurnUpserted { turn } => {
            let outcome = match turn.status {
                TurnStatus::Completed => "completed",
                TurnStatus::Interrupted => "interrupted",
                TurnStatus::Failed { .. } => "failed",
                TurnStatus::Queued | TurnStatus::Running => return out,
            };
            // A queued turn cancelled before it started did no work worth telling of.
            let (Some(_), Some(ended)) = (turn.started_at, turn.ended_at) else {
                return out;
            };
            if ended < since {
                return out;
            }
            let provider = ochre.read(|s| {
                s.threads
                    .get(&turn.thread_id)
                    // T3's default provider instance ids.
                    .map(|t| match t.provider {
                        ochre_core::ProviderKind::ClaudeCode => "claudeAgent",
                        ochre_core::ProviderKind::OpenCode => "opencode",
                        ochre_core::ProviderKind::Codex => "codex",
                        ochre_core::ProviderKind::Pi => "pi",
                        ochre_core::ProviderKind::Muse => "muse",
                        ochre_core::ProviderKind::Kiro => "kiro",
                        ochre_core::ProviderKind::Grok => "grok",
                        ochre_core::ProviderKind::Fx => "fx",
                        ochre_core::ProviderKind::Antigravity => "antigravity",
                        ochre_core::ProviderKind::Acp => "acpRegistry",
                    })
            });
            let actor = match provider {
                Some(p) => json!({ "type": "agent", "id": p }),
                None => json!({ "type": "agent" }),
            };
            if let Some(mut m) = envelope(
                format!("thread.run_settled:{}", turn.id),
                &turn.thread_id,
                ended,
                actor,
            ) {
                m["type"] = json!("thread.run_settled");
                m["runId"] = json!(turn.id);
                m["outcome"] = json!(outcome);
                out.push(m);
            }
        }
        Event::RequestUpserted { request } => {
            let kind = match request.kind {
                RequestKind::Questions { .. } => "user_input",
                RequestKind::ToolApproval { .. } => "approval",
            };
            match &request.decision {
                None => {
                    if request.created_at < since {
                        return out;
                    }
                    if let Some(mut m) = envelope(
                        format!("thread.needs_input:{}", request.id),
                        &request.thread_id,
                        request.created_at,
                        json!({ "type": "agent" }),
                    ) {
                        m["type"] = json!("thread.needs_input");
                        m["requestId"] = json!(request.id);
                        m["kind"] = json!(kind);
                        out.push(m);
                    }
                }
                Some(decision) => {
                    // A request still open when its turn ended is closed by Ochre, not a person.
                    let cancelled = matches!(decision, RequestDecision::Deny { message: Some(m) } if m == "The turn ended.");
                    let resolution = if cancelled { "cancelled" } else { "resolved" };
                    let actor = if cancelled { "system" } else { "user" };
                    if let Some(mut m) = envelope(
                        format!("thread.input_resolved:{}", request.id),
                        &request.thread_id,
                        crate::provider::now_ms(),
                        json!({ "type": actor }),
                    ) {
                        m["type"] = json!("thread.input_resolved");
                        m["requestId"] = json!(request.id);
                        m["kind"] = json!(kind);
                        m["resolution"] = json!(resolution);
                        out.push(m);
                    }
                }
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, thread: &str) -> Value {
        json!({ "id": id, "type": "thread.run_settled", "threadId": thread, "projectId": "p", "isSubagentChild": false, "occurredAt": iso(1_000) })
    }

    #[test]
    fn repeats_are_one_milestone_and_cursors_page_as_t3() {
        let hub = Hub::new(1_000);
        let all = Filter::default();
        // From now: nothing old.
        hub.publish(m("a", "t1"));
        let page = hub.read(None, None, &all, 10, 2_000);
        assert!(page.events.is_empty() && !page.truncated);
        let now = page.cursor;
        hub.publish(m("a", "t1"));
        hub.publish(m("b", "t2"));
        hub.publish(m("c", "t1"));
        let page = hub.read(Some(&now), None, &all, 1, 2_000);
        assert_eq!(page.events.len(), 1);
        assert_eq!(page.events[0].0["id"], "b");
        assert!(page.has_more);
        let page = hub.read(Some(&page.cursor), None, &all, 10, 2_000);
        assert_eq!(page.events[0].0["id"], "c");
        assert!(!page.has_more);
        // A cursor from another run replays what is kept and says so.
        let page = hub.read(Some("zz.3"), None, &all, 10, 2_000);
        assert_eq!(page.events.len(), 3);
        assert!(page.truncated);
        // Filtered by thread.
        let t2 = Filter {
            thread_ids: Some(vec!["t2".into()]),
            ..Default::default()
        };
        let page = hub.read(Some("zz.0"), None, &t2, 10, 2_000);
        assert_eq!(page.events.len(), 1);
    }

    #[tokio::test]
    async fn follow_replays_then_goes_live() {
        let hub = Hub::new(1_000);
        let start = hub.read(None, None, &Filter::default(), 1, 1_000).cursor;
        hub.publish(m("a", "t1"));
        hub.publish(m("b", "t2"));
        let t1 = Filter {
            thread_ids: Some(vec!["t1".into()]),
            ..Default::default()
        };
        let mut f = hub.follow(Some(&start), None, t1, 2_000);
        assert!(f.cursor.ends_with(".0"));
        assert!(matches!(f.next().await, Some(FollowItem::Milestone(e, _)) if e["id"] == "a"));
        assert!(matches!(f.next().await, Some(FollowItem::Position(c)) if c.ends_with(".2")));
        hub.publish(m("c", "t2"));
        hub.publish(m("d", "t1"));
        assert!(matches!(f.next().await, Some(FollowItem::Position(_))));
        assert!(matches!(f.next().await, Some(FollowItem::Milestone(e, _)) if e["id"] == "d"));
    }
}
