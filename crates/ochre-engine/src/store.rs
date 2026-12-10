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

    /// Trims the event log to its window.
    pub fn compact(&self) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM events WHERE seq <= (SELECT MAX(seq) FROM events) - ?1",
            params![EVENT_LOG_WINDOW],
        )?;
        Ok(())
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
}
