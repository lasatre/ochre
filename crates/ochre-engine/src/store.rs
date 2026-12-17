use ochre_core::{Effect, Event, State};
use rusqlite::{Connection, params};
use std::path::Path;

/// Durable state: event log, projections and outbox, written in one transaction per command.
pub struct Store {
    conn: Connection,
}

/// How many events the log keeps. Projections, not the log, are the source of truth.
const EVENT_LOG_WINDOW: i64 = 20_000;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("stored row does not decode: {0}")]
    Decode(#[from] serde_json::Error),
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, StoreError> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS events (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, body TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS entities (
                 kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY (kind, id));
             CREATE TABLE IF NOT EXISTS outbox (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);",
        )?;
        Ok(Self { conn })
    }

    pub fn load(&self) -> Result<State, StoreError> {
        let mut state = State::default();
        let mut stmt = self.conn.prepare("SELECT kind, body FROM entities")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (kind, body) = row?;
            match kind.as_str() {
                "project" => {
                    let v: ochre_core::Project = serde_json::from_str(&body)?;
                    state.projects.insert(v.id.clone(), v);
                }
                "thread" => {
                    let v: ochre_core::Thread = serde_json::from_str(&body)?;
                    state.threads.insert(v.id.clone(), v);
                }
                "turn" => {
                    let v: ochre_core::Turn = serde_json::from_str(&body)?;
                    state.turns.insert(v.id.clone(), v);
                }
                "item" => {
                    let v: ochre_core::Item = serde_json::from_str(&body)?;
                    state.items.insert(v.id.clone(), v);
                }
                "request" => {
                    let v: ochre_core::Request = serde_json::from_str(&body)?;
                    state.requests.insert(v.id.clone(), v);
                }
                other => tracing::warn!(kind = other, "skipping unknown entity kind"),
            }
        }
        state.reindex();
        Ok(state)
    }

    /// Commits events, their projections and outbox effects atomically.
    pub fn commit(
        &mut self,
        at: i64,
        events: &[Event],
        effects: &[Effect],
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        for event in events {
            tx.execute(
                "INSERT INTO events (at, body) VALUES (?1, ?2)",
                params![at, serde_json::to_string(event)?],
            )?;
            project(&tx, event)?;
        }
        for effect in effects {
            tx.execute(
                "INSERT INTO outbox (body) VALUES (?1)",
                params![serde_json::to_string(effect)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The worker took the effects in hand. Effects belong to live provider processes, so a
    /// restart retires them instead of replaying them (see `recover`).
    pub fn clear_outbox(&self) -> Result<(), StoreError> {
        self.conn.execute("DELETE FROM outbox", [])?;
        Ok(())
    }

    /// The seq of the newest event ever committed (0 for none). Survives trimming of the log.
    pub fn head_seq(&self) -> Result<u64, StoreError> {
        let seq: Option<i64> = self
            .conn
            .query_row(
                "SELECT seq FROM sqlite_sequence WHERE name = 'events'",
                [],
                |r| r.get(0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e),
            })?;
        Ok(seq.unwrap_or(0).max(0) as u64)
    }

    /// Up to `limit` events with a seq above `since`, oldest first, or `None` when the log no
    /// longer holds the event right after `since` (trimmed away) or `since` is ahead of the log.
    /// A client resumes from the seq it last applied, so a gap means it needs a snapshot.
    pub fn events_since(
        &self,
        since: u64,
        limit: usize,
    ) -> Result<Option<Vec<(u64, Event)>>, StoreError> {
        let head = self.head_seq()?;
        if since > head {
            return Ok(None);
        }
        if since == head {
            return Ok(Some(Vec::new()));
        }
        let mut stmt = self
            .conn
            .prepare("SELECT seq, body FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2")?;
        let rows = stmt.query_map(params![since as i64, limit as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut events = Vec::new();
        for row in rows {
            let (seq, body) = row?;
            events.push((seq as u64, serde_json::from_str(&body)?));
        }
        // Seqs are consecutive, so the first one is `since + 1` unless the log was trimmed.
        if events.first().is_none_or(|(seq, _)| *seq != since + 1) {
            return Ok(None);
        }
        Ok(Some(events))
    }

    /// Keeps the newest `keep` events of the log.
    pub fn trim_events_to(&self, keep: u64) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM events WHERE seq <= (SELECT MAX(seq) FROM events) - ?1",
            params![keep as i64],
        )?;
        Ok(())
    }

    /// Trims the event log to its window.
    pub fn compact(&self) -> Result<(), StoreError> {
        self.trim_events_to(EVENT_LOG_WINDOW as u64)
    }
}

fn upsert(
    tx: &rusqlite::Transaction<'_>,
    kind: &str,
    id: &str,
    body: String,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO entities (kind, id, body) VALUES (?1, ?2, ?3)
         ON CONFLICT(kind, id) DO UPDATE SET body = excluded.body",
        params![kind, id, body],
    )?;
    Ok(())
}

fn project(tx: &rusqlite::Transaction<'_>, event: &Event) -> Result<(), StoreError> {
    match event {
        Event::ProjectCreated { project } | Event::ProjectUpdated { project } => upsert(
            tx,
            "project",
            project.id.as_str(),
            serde_json::to_string(project)?,
        ),
        Event::ProjectDeleted { project_id } => {
            tx.execute(
                "DELETE FROM entities WHERE kind = 'project' AND id = ?1",
                params![project_id.as_str()],
            )?;
            Ok(())
        }
        Event::ProjectScriptsSet {
            project_id,
            scripts,
        } => {
            tx.execute(
                "UPDATE entities SET body = json_set(body, '$.scripts', json(?2))
                 WHERE kind = 'project' AND id = ?1",
                params![project_id.as_str(), serde_json::to_string(scripts)?],
            )?;
            Ok(())
        }
        Event::ThreadUpserted { thread } => upsert(
            tx,
            "thread",
            thread.id.as_str(),
            serde_json::to_string(thread)?,
        ),
        Event::ThreadDeleted { thread_id } => {
            tx.execute(
                "DELETE FROM entities WHERE kind = 'thread' AND id = ?1",
                params![thread_id.as_str()],
            )?;
            tx.execute(
                "DELETE FROM entities WHERE kind IN ('turn', 'item', 'request')
                 AND json_extract(body, '$.thread_id') = ?1",
                params![thread_id.as_str()],
            )?;
            Ok(())
        }
        Event::TurnsRemoved { turn_ids, .. } => {
            for id in turn_ids {
                tx.execute(
                    "DELETE FROM entities WHERE kind = 'turn' AND id = ?1",
                    params![id.as_str()],
                )?;
                tx.execute(
                    "DELETE FROM entities WHERE kind IN ('item', 'request')
                     AND json_extract(body, '$.turn_id') = ?1",
                    params![id.as_str()],
                )?;
            }
            Ok(())
        }
        Event::TurnUpserted { turn } => {
            upsert(tx, "turn", turn.id.as_str(), serde_json::to_string(turn)?)
        }
        Event::ItemUpserted { item } => {
            upsert(tx, "item", item.id.as_str(), serde_json::to_string(item)?)
        }
        Event::RequestUpserted { request } => upsert(
            tx,
            "request",
            request.id.as_str(),
            serde_json::to_string(request)?,
        ),
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use ochre_core::*;

    #[test]
    fn projections_survive_reopen_and_thread_delete_cascades() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sqlite");
        let mut state = State::default();
        let mut store = Store::open(&path).unwrap();
        let p = ProjectId::new();
        let t = ThreadId::new();
        let cmds = [
            Command::CreateProject {
                project_id: p.clone(),
                name: "p".into(),
                root: "/w".into(),
            },
            Command::CreateThread {
                thread_id: t.clone(),
                project_id: p.clone(),
                title: "t".into(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                permission_mode: PermissionMode::Supervised,
                worktree: None,
                model_options: Default::default(),
                delegated_from: None,
            },
            Command::SendMessage {
                thread_id: t.clone(),
                turn_id: TurnId::new(),
                item_id: ItemId::new(),
                text: "hi".into(),
                scheduled_task_id: None,
                notification: None,
                selection: None,
                output_schema: None,
            },
            Command::SetProjectScripts {
                project_id: p.clone(),
                scripts: vec![ProjectScript {
                    id: "dev".into(),
                    name: "Dev".into(),
                    command: "bun dev".into(),
                    icon: ScriptIcon::Play,
                    run_on_worktree_create: false,
                    keybinding: Some("mod+shift+r".into()),
                    ..Default::default()
                }],
            },
        ];
        for c in cmds {
            let d = decide(&state, &c, 1).unwrap();
            store.commit(1, &d.events, &d.effects).unwrap();
            d.events.iter().for_each(|e| state.apply(e));
        }
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.load().unwrap(), state);
        assert_eq!(
            ochre_core::recovery(&state, 1).len(),
            1,
            "the open turn fails on restart"
        );
        let mut store = store;
        let d = decide(&state, &Command::DeleteThread { thread_id: t }, 2).unwrap();
        store.commit(2, &d.events, &d.effects).unwrap();
        d.events.iter().for_each(|e| state.apply(e));
        assert_eq!(store.load().unwrap(), state);
        assert!(state.items.is_empty());
    }

    fn project_event(name: &str) -> Event {
        Event::ProjectCreated {
            project: Project {
                id: ProjectId::new(),
                name: name.into(),
                root: "/w".into(),
                created_at: 1,
                scripts: vec![],
                pinned_at: None,
                archived_at: None,
                icon: None,
                favicon_path: None,
                tracked_folders: vec![],
            },
        }
    }

    #[test]
    fn events_since_resumes_within_the_log_and_refuses_a_gap() {
        let mut store = Store::in_memory().unwrap();
        assert_eq!(store.head_seq().unwrap(), 0);
        assert_eq!(store.events_since(0, 10).unwrap(), Some(vec![]));
        for n in 0..5 {
            store
                .commit(1, &[project_event(&n.to_string())], &[])
                .unwrap();
        }
        assert_eq!(store.head_seq().unwrap(), 5);
        let after_two = store.events_since(2, 10).unwrap().unwrap();
        assert_eq!(
            after_two.iter().map(|(s, _)| *s).collect::<Vec<_>>(),
            [3, 4, 5]
        );
        assert_eq!(store.events_since(0, 2).unwrap().unwrap().len(), 2);
        assert_eq!(store.events_since(5, 10).unwrap(), Some(vec![]));
        assert_eq!(store.events_since(6, 10).unwrap(), None, "ahead of the log");

        store.trim_events_to(2).unwrap();
        assert_eq!(store.head_seq().unwrap(), 5, "the head outlives trimming");
        assert_eq!(
            store.events_since(1, 10).unwrap(),
            None,
            "event 2 was trimmed"
        );
        assert_eq!(store.events_since(3, 10).unwrap().unwrap().len(), 2);
    }
}
