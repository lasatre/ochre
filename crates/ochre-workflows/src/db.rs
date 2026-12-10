//! The journal: runs, their steps, the shared store, signals, pools and trigger cursors, in a
//! SQLite file of the engine's own (T3 keeps these in its database; Ochre keeps scheduled
//! tasks and workflows apart from the event log too).

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::{Value, json};

pub type Millis = i64;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("workflow store: {0}")]
    Sql(#[from] rusqlite::Error),
}

type Result<T> = std::result::Result<T, DbError>;

/// A run of a workflow.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub workflow: String,
    pub version: u32,
    pub key: Option<String>,
    /// running, waiting, paused, completed, stopped, skipped or cancelled.
    pub status: String,
    pub detail: Option<String>,
    pub title: String,
    pub tags: Vec<String>,
    pub subject: Option<Value>,
    pub payload: Value,
    pub parent_run: Option<String>,
    pub parent_step: Option<String>,
    pub trigger: Option<String>,
    pub created_at: Millis,
    pub ended_at: Option<Millis>,
    pub end_reason: Option<String>,
    pub result: Option<Value>,
    pub error: Option<String>,
    /// Paused for a person: `resumeAfter` does not resume it.
    pub held: bool,
    pub resume_attempt: i64,
    pub resume_at: Option<Millis>,
    pub needs_drive: bool,
    /// `pending`, `done` or `failed` once the run ended and has a cleanup hook.
    pub end_state: Option<String>,
    pub end_attempts: i64,
    pub end_at: Option<Millis>,
    pub updated_at: Millis,
    /// Waiting for a place under the workflow's `concurrency`.
    pub queued: bool,
}

impl Run {
    pub fn is_ended(&self) -> bool {
        matches!(
            self.status.as_str(),
            "completed" | "stopped" | "skipped" | "cancelled"
        )
    }
}

/// One journaled step of a run.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub run_id: String,
    pub name: String,
    /// step, sleep, wait, ask, agent, invoke, queue, title, tags or subject.
    pub kind: String,
    /// running, open, returned, invalid, done or failed.
    pub status: String,
    pub value: Option<Value>,
    pub error: Option<String>,
    pub spec: Value,
    pub thread: Option<String>,
    pub resume_at: Option<Millis>,
    pub timeout_at: Option<Millis>,
    pub attempts: i64,
    pub seq: i64,
    pub extra: Value,
    pub released: bool,
    pub created_at: Millis,
    pub updated_at: Millis,
}

/// What a `jput` may set; fields left `None` keep what the row has.
#[derive(Clone, Debug, Default)]
pub struct EntryPatch {
    pub kind: Option<String>,
    pub status: Option<String>,
    pub value: Option<Value>,
    pub error: Option<String>,
    pub spec: Option<Value>,
    pub thread: Option<String>,
    pub resume_at: Option<Option<Millis>>,
    pub timeout_at: Option<Option<Millis>>,
    pub extra: Option<Value>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Signal {
    pub id: String,
    pub workflow: Option<String>,
    pub channel: Option<String>,
    pub run_id: Option<String>,
    pub wait: Option<String>,
    pub value: Value,
    pub expires_at: Millis,
}

pub struct Db {
    conn: Mutex<Connection>,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS runs (
  id TEXT PRIMARY KEY, workflow TEXT NOT NULL, version INTEGER NOT NULL, key TEXT,
  status TEXT NOT NULL, detail TEXT, title TEXT NOT NULL, tags TEXT NOT NULL DEFAULT '[]',
  subject TEXT, payload TEXT NOT NULL, parent_run TEXT, parent_step TEXT, trigger TEXT,
  created_at INTEGER NOT NULL, ended_at INTEGER, end_reason TEXT, result TEXT, error TEXT,
  held INTEGER NOT NULL DEFAULT 0, resume_attempt INTEGER NOT NULL DEFAULT 0, resume_at INTEGER,
  needs_drive INTEGER NOT NULL DEFAULT 0, end_state TEXT, end_attempts INTEGER NOT NULL DEFAULT 0,
  end_at INTEGER, updated_at INTEGER NOT NULL, queued INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS runs_key ON runs (workflow, key) WHERE key IS NOT NULL;
CREATE INDEX IF NOT EXISTS runs_status ON runs (status, updated_at);
CREATE INDEX IF NOT EXISTS runs_parent ON runs (parent_run);
CREATE TABLE IF NOT EXISTS journal (
  run_id TEXT NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL, status TEXT NOT NULL,
  value TEXT, error TEXT, spec TEXT NOT NULL DEFAULT 'null', thread TEXT, resume_at INTEGER,
  timeout_at INTEGER, attempts INTEGER NOT NULL DEFAULT 0, seq INTEGER NOT NULL DEFAULT 0,
  extra TEXT NOT NULL DEFAULT '{}', released INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  PRIMARY KEY (run_id, name)
);
CREATE INDEX IF NOT EXISTS journal_open ON journal (status, kind);
CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS signals (
  id TEXT PRIMARY KEY, workflow TEXT, channel TEXT, run_id TEXT, wait TEXT,
  value TEXT NOT NULL, expires_at INTEGER NOT NULL, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS signal_ids (id TEXT PRIMARY KEY, kept_until INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS triggers (trigger_id TEXT PRIMARY KEY, state TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS hooks (workflow TEXT NOT NULL, name TEXT NOT NULL, secret TEXT NOT NULL, PRIMARY KEY (workflow, name));
CREATE TABLE IF NOT EXISTS holds (run_id TEXT NOT NULL, name TEXT NOT NULL, pool TEXT NOT NULL, lim INTEGER NOT NULL, PRIMARY KEY (run_id, name));
CREATE TABLE IF NOT EXISTS counters (name TEXT PRIMARY KEY, n INTEGER NOT NULL);
";

fn text(v: &Value) -> String {
    v.to_string()
}

fn parse(s: Option<String>) -> Option<Value> {
    s.and_then(|s| serde_json::from_str(&s).ok())
}

const RUN_COLS: &str = "id, workflow, version, key, status, detail, title, tags, subject, payload, parent_run, parent_step, trigger, created_at, ended_at, end_reason, result, error, held, resume_attempt, resume_at, needs_drive, end_state, end_attempts, end_at, updated_at, queued";

fn run_of(r: &Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        workflow: r.get(1)?,
        version: r.get(2)?,
        key: r.get(3)?,
        status: r.get(4)?,
        detail: r.get(5)?,
        title: r.get(6)?,
        tags: parse(r.get(7)?)
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        subject: parse(r.get(8)?),
        payload: parse(r.get(9)?).unwrap_or(Value::Null),
        parent_run: r.get(10)?,
        parent_step: r.get(11)?,
        trigger: r.get(12)?,
        created_at: r.get(13)?,
        ended_at: r.get(14)?,
        end_reason: r.get(15)?,
        result: parse(r.get(16)?),
        error: r.get(17)?,
        held: r.get::<_, i64>(18)? != 0,
        resume_attempt: r.get(19)?,
        resume_at: r.get(20)?,
        needs_drive: r.get::<_, i64>(21)? != 0,
        end_state: r.get(22)?,
        end_attempts: r.get(23)?,
        end_at: r.get(24)?,
        updated_at: r.get(25)?,
        queued: r.get::<_, i64>(26)? != 0,
    })
}

const ENTRY_COLS: &str = "run_id, name, kind, status, value, error, spec, thread, resume_at, timeout_at, attempts, seq, extra, released, created_at, updated_at";

fn entry_of(r: &Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        run_id: r.get(0)?,
        name: r.get(1)?,
        kind: r.get(2)?,
        status: r.get(3)?,
        value: parse(r.get(4)?),
        error: r.get(5)?,
        spec: parse(r.get(6)?).unwrap_or(Value::Null),
        thread: r.get(7)?,
        resume_at: r.get(8)?,
        timeout_at: r.get(9)?,
        attempts: r.get(10)?,
        seq: r.get(11)?,
        extra: parse(r.get(12)?).unwrap_or_else(|| json!({})),
        released: r.get::<_, i64>(13)? != 0,
        created_at: r.get(14)?,
        updated_at: r.get(15)?,
    })
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A number that only goes up, for ordering queues.
    pub fn next(&self, counter: &str) -> Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO counters (name, n) VALUES (?1, 1) ON CONFLICT(name) DO UPDATE SET n = n + 1",
            params![counter],
        )?;
        Ok(c.query_row(
            "SELECT n FROM counters WHERE name = ?1",
            params![counter],
            |r| r.get(0),
        )?)
    }

    // ---- runs ----------------------------------------------------------------------------------

    pub fn insert_run(&self, run: &Run) -> Result<()> {
        self.c().execute(
            &format!("INSERT INTO runs ({RUN_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27)"),
            params![
                run.id, run.workflow, run.version, run.key, run.status, run.detail, run.title,
                text(&json!(run.tags)), run.subject.as_ref().map(text), text(&run.payload),
                run.parent_run, run.parent_step, run.trigger, run.created_at, run.ended_at,
                run.end_reason, run.result.as_ref().map(text), run.error, run.held as i64,
                run.resume_attempt, run.resume_at, run.needs_drive as i64, run.end_state,
                run.end_attempts, run.end_at, run.updated_at, run.queued as i64
            ],
        )?;
        Ok(())
    }

    pub fn run(&self, id: &str) -> Result<Option<Run>> {
        Ok(self
            .c()
            .query_row(
                &format!("SELECT {RUN_COLS} FROM runs WHERE id = ?1"),
                params![id],
                run_of,
            )
            .optional()?)
    }

    pub fn run_by_key(&self, workflow: &str, key: &str) -> Result<Option<Run>> {
        Ok(self
            .c()
            .query_row(
                &format!("SELECT {RUN_COLS} FROM runs WHERE workflow = ?1 AND key = ?2"),
                params![workflow, key],
                run_of,
            )
            .optional()?)
    }

    /// Runs matching a `WHERE` fragment, newest first.
    pub fn runs_where(&self, clause: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Run>> {
        let c = self.c();
        let sql =
            format!("SELECT {RUN_COLS} FROM runs WHERE {clause} ORDER BY created_at DESC, id DESC");
        let mut stmt = c.prepare(&sql)?;
        let rows = stmt.query_map(args, run_of)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn all_runs(&self) -> Result<Vec<Run>> {
        self.runs_where("1 = 1", &[])
    }

    /// Updates columns by name from JSON values (`null` clears).
    pub fn set_run(&self, id: &str, now: Millis, fields: &[(&str, Value)]) -> Result<()> {
        let c = self.c();
        let mut sets = vec!["updated_at = ?1".to_owned()];
        let mut args: Vec<rusqlite::types::Value> = vec![now.into()];
        for (i, (col, v)) in fields.iter().enumerate() {
            sets.push(format!("{col} = ?{}", i + 2));
            args.push(match v {
                Value::Null => rusqlite::types::Value::Null,
                Value::Bool(b) => (*b as i64).into(),
                Value::Number(n) if n.is_i64() => n.as_i64().unwrap_or_default().into(),
                Value::Number(n) => n.as_f64().unwrap_or_default().into(),
                Value::String(s) => s.clone().into(),
                other => other.to_string().into(),
            });
        }
        args.push(id.to_owned().into());
        let sql = format!(
            "UPDATE runs SET {} WHERE id = ?{}",
            sets.join(", "),
            fields.len() + 2
        );
        c.execute(&sql, rusqlite::params_from_iter(args))?;
        Ok(())
    }

    pub fn delete_run(&self, id: &str) -> Result<()> {
        let c = self.c();
        c.execute("DELETE FROM journal WHERE run_id = ?1", params![id])?;
        c.execute("DELETE FROM holds WHERE run_id = ?1", params![id])?;
        c.execute("DELETE FROM runs WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ---- journal -------------------------------------------------------------------------------

    pub fn entry(&self, run: &str, name: &str) -> Result<Option<Entry>> {
        Ok(self
            .c()
            .query_row(
                &format!("SELECT {ENTRY_COLS} FROM journal WHERE run_id = ?1 AND name = ?2"),
                params![run, name],
                entry_of,
            )
            .optional()?)
    }

    pub fn entries(&self, run: &str) -> Result<Vec<Entry>> {
        let c = self.c();
        let mut stmt = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM journal WHERE run_id = ?1 ORDER BY created_at, rowid"
        ))?;
        let rows = stmt.query_map(params![run], entry_of)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn entries_where(&self, clause: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Entry>> {
        let c = self.c();
        let mut stmt = c.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM journal WHERE {clause} ORDER BY seq, created_at, rowid"
        ))?;
        let rows = stmt.query_map(args, entry_of)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn put_entry(
        &self,
        run: &str,
        name: &str,
        patch: EntryPatch,
        now: Millis,
    ) -> Result<Entry> {
        let existing = self.entry(run, name)?;
        let c = self.c();
        match existing {
            None => {
                c.execute(
                    "INSERT INTO journal (run_id, name, kind, status, value, error, spec, thread, resume_at, timeout_at, attempts, seq, extra, released, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,0,0,?11,0,?12,?12)",
                    params![
                        run,
                        name,
                        patch.kind.clone().unwrap_or_else(|| "step".into()),
                        patch.status.clone().unwrap_or_else(|| "running".into()),
                        patch.value.as_ref().map(text),
                        patch.error,
                        text(&patch.spec.clone().unwrap_or(Value::Null)),
                        patch.thread,
                        patch.resume_at.flatten(),
                        patch.timeout_at.flatten(),
                        text(&patch.extra.clone().unwrap_or_else(|| json!({}))),
                        now
                    ],
                )?;
            }
            Some(old) => {
                let started = patch.status.as_deref() == Some("running") && old.status != "running";
                c.execute(
                    "UPDATE journal SET kind=?3, status=?4, value=?5, error=?6, spec=?7, thread=?8, resume_at=?9, timeout_at=?10, extra=?11, attempts=?12, updated_at=?13 WHERE run_id=?1 AND name=?2",
                    params![
                        run,
                        name,
                        patch.kind.unwrap_or(old.kind),
                        patch.status.unwrap_or(old.status),
                        patch.value.or(old.value).as_ref().map(text),
                        patch.error.or(old.error),
                        text(&patch.spec.unwrap_or(old.spec)),
                        patch.thread.or(old.thread),
                        patch.resume_at.unwrap_or(old.resume_at),
                        patch.timeout_at.unwrap_or(old.timeout_at),
                        text(&patch.extra.unwrap_or(old.extra)),
                        old.attempts + started as i64,
                        now
                    ],
                )?;
            }
        }
        drop(c);
        Ok(self
            .entry(run, name)?
            .unwrap_or_else(|| unreachable_entry(run, name)))
    }

    pub fn set_entry_seq(&self, run: &str, name: &str, seq: i64) -> Result<()> {
        self.c().execute(
            "UPDATE journal SET seq = ?3 WHERE run_id = ?1 AND name = ?2",
            params![run, name, seq],
        )?;
        Ok(())
    }

    pub fn clear_thread(&self, run: &str, name: &str) -> Result<()> {
        self.c().execute(
            "UPDATE journal SET thread = NULL WHERE run_id = ?1 AND name = ?2",
            params![run, name],
        )?;
        Ok(())
    }

    pub fn set_released(&self, run: &str, name: &str, released: bool) -> Result<()> {
        self.c().execute(
            "UPDATE journal SET released = ?3 WHERE run_id = ?1 AND name = ?2",
            params![run, name, released as i64],
        )?;
        Ok(())
    }

    pub fn delete_entry(&self, run: &str, name: &str) -> Result<()> {
        self.c().execute(
            "DELETE FROM journal WHERE run_id = ?1 AND name = ?2",
            params![run, name],
        )?;
        Ok(())
    }

    // ---- store ---------------------------------------------------------------------------------

    pub fn kv_get(&self, key: &str) -> Result<Option<Value>> {
        Ok(parse(
            self.c()
                .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |r| {
                    r.get(0)
                })
                .optional()?,
        ))
    }

    pub fn kv_set(&self, key: &str, value: &Value, now: Millis) -> Result<()> {
        self.c().execute(
            "INSERT INTO kv (key, value, updated_at) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, text(value), now],
        )?;
        Ok(())
    }

    pub fn kv_delete(&self, key: &str) -> Result<()> {
        self.c()
            .execute("DELETE FROM kv WHERE key = ?1", params![key])?;
        Ok(())
    }

    pub fn kv_list(&self, prefix: &str) -> Result<Vec<(String, Value)>> {
        let c = self.c();
        let mut stmt = c.prepare("SELECT key, value FROM kv ORDER BY key")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .filter_map(|(k, v)| Some((k, serde_json::from_str(&v).ok()?)))
            .collect())
    }

    // ---- signals -------------------------------------------------------------------------------

    pub fn signal_id_seen(&self, id: &str, now: Millis) -> Result<bool> {
        let c = self.c();
        c.execute("DELETE FROM signal_ids WHERE kept_until < ?1", params![now])?;
        Ok(c.query_row(
            "SELECT 1 FROM signal_ids WHERE id = ?1",
            params![id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
    }

    pub fn remember_signal_id(&self, id: &str, kept_until: Millis) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO signal_ids (id, kept_until) VALUES (?1,?2)",
            params![id, kept_until],
        )?;
        Ok(())
    }

    pub fn buffer_signal(&self, s: &Signal, now: Millis) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO signals (id, workflow, channel, run_id, wait, value, expires_at, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![s.id, s.workflow, s.channel, s.run_id, s.wait, text(&s.value), s.expires_at, now],
        )?;
        Ok(())
    }

    /// The oldest buffered signal for a run's wait or its workflow's channel; taken off.
    pub fn take_signal(
        &self,
        run: &str,
        wait: &str,
        workflow: &str,
        channel: Option<&str>,
        now: Millis,
    ) -> Result<Option<Value>> {
        let c = self.c();
        c.execute("DELETE FROM signals WHERE expires_at < ?1", params![now])?;
        let found: Option<(String, String)> = c
            .query_row(
                "SELECT id, value FROM signals WHERE (run_id = ?1 AND wait = ?2) OR (channel IS NOT NULL AND channel = ?4 AND (workflow IS NULL OR workflow = ?3)) ORDER BY created_at, rowid LIMIT 1",
                params![run, wait, workflow, channel],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((id, value)) = found {
            c.execute("DELETE FROM signals WHERE id = ?1", params![id])?;
            return Ok(serde_json::from_str(&value).ok());
        }
        Ok(None)
    }

    // ---- triggers and hooks --------------------------------------------------------------------

    pub fn trigger_state(&self, id: &str) -> Result<Option<Value>> {
        Ok(parse(
            self.c()
                .query_row(
                    "SELECT state FROM triggers WHERE trigger_id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()?,
        ))
    }

    pub fn set_trigger_state(&self, id: &str, state: &Value) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO triggers (trigger_id, state) VALUES (?1,?2)",
            params![id, text(state)],
        )?;
        Ok(())
    }

    pub fn hook_secret(&self, workflow: &str, name: &str) -> Result<Option<String>> {
        Ok(self
            .c()
            .query_row(
                "SELECT secret FROM hooks WHERE workflow = ?1 AND name = ?2",
                params![workflow, name],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_hook_secret(&self, workflow: &str, name: &str, secret: &str) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO hooks (workflow, name, secret) VALUES (?1,?2,?3)",
            params![workflow, name, secret],
        )?;
        Ok(())
    }

    // ---- pools ---------------------------------------------------------------------------------

    pub fn holds(&self, pool: &str) -> Result<Vec<(String, String, i64)>> {
        let c = self.c();
        let mut stmt = c.prepare("SELECT run_id, name, lim FROM holds WHERE pool = ?1")?;
        let rows = stmt.query_map(params![pool], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn add_hold(&self, run: &str, name: &str, pool: &str, limit: i64) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO holds (run_id, name, pool, lim) VALUES (?1,?2,?3,?4)",
            params![run, name, pool, limit],
        )?;
        Ok(())
    }

    pub fn drop_hold(&self, run: &str, name: &str) -> Result<()> {
        self.c().execute(
            "DELETE FROM holds WHERE run_id = ?1 AND name = ?2",
            params![run, name],
        )?;
        Ok(())
    }

    pub fn holds_of(&self, run: &str) -> Result<Vec<(String, String)>> {
        let c = self.c();
        let mut stmt = c.prepare("SELECT name, pool FROM holds WHERE run_id = ?1")?;
        let rows = stmt.query_map(params![run], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn unreachable_entry(run: &str, name: &str) -> Entry {
    Entry {
        run_id: run.to_owned(),
        name: name.to_owned(),
        kind: "step".into(),
        status: "running".into(),
        value: None,
        error: None,
        spec: Value::Null,
        thread: None,
        resume_at: None,
        timeout_at: None,
        attempts: 0,
        seq: 0,
        extra: json!({}),
        released: false,
        created_at: 0,
        updated_at: 0,
    }
}
