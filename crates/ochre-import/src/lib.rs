//! One-time, read-only importer from T3 Code's `statev2.sqlite` into Ochre.
//!
//! Safety: the caller names the live T3 database, but this crate never opens it. It copies the
//! database file plus its `-wal`/`-shm` sidecars into a fresh temporary directory with
//! [`std::fs::copy`] and opens only the copy with `SQLITE_OPEN_READ_ONLY`.
//!
//! The output is a plain-data [`ImportPlan`] of `ochre_core` entities rather than a list of
//! `Command`s: Ochre's pure decider stamps the replay time on project, thread and turn
//! timestamps and cannot create a finished turn at fixed times, so a faithful import needs a
//! new engine method that appends `ProjectCreated`/`ThreadUpserted`/`TurnUpserted`/
//! `ItemUpserted` events directly. See the PR description for the exact signature.

use std::collections::BTreeMap;
use std::path::Path;

use ochre_core::Item;
use ochre_core::ItemId;
use ochre_core::ItemKind;
use ochre_core::Millis;
use ochre_core::PermissionMode;
use ochre_core::Project;
use ochre_core::ProjectId;
use ochre_core::ProviderKind;
use ochre_core::PullRequestLink;
use ochre_core::Thread;
use ochre_core::ThreadId;
use ochre_core::Turn;
use ochre_core::TurnId;
use ochre_core::TurnStatus;
use ochre_core::WorktreeRef;
use rusqlite::Connection;
use rusqlite::OpenFlags;
use serde_json::Value;

/// Status message Ochre requires for open turns imported mid-flight, and the fallback for
/// failed runs whose error text was not found.
pub const IMPORT_FAILURE_MESSAGE: &str = "Imported from T3 Code";

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("copying the source database failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("reading the database copy failed: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Counts of imported and skipped rows, by kind. Numbers only; no content from the source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportStats {
    pub projects_imported: u64,
    pub threads_imported: u64,
    pub turns_imported: u64,
    pub items_imported: u64,
    /// Imported items by Ochre item kind: `user-message`, `assistant-text`, `reasoning`,
    /// `tool-call`, `error`.
    pub items_by_kind: BTreeMap<&'static str, u64>,
    /// Skipped rows by reason, e.g. `thread:provider-unsupported`, `item:type-checkpoint`.
    pub skipped: BTreeMap<String, u64>,
}

impl ImportStats {
    fn skip(&mut self, reason: &str) {
        *self.skipped.entry(reason.to_owned()).or_default() += 1;
    }
}

/// The imported history as Ochre entities, in source order: projects, then each project's
/// threads by creation time, each thread's turns by run ordinal, and each turn's items by their
/// ordinal. All ids are fresh uuid v7, generated in this order, so order is preserved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportPlan {
    pub projects: Vec<Project>,
    pub threads: Vec<Thread>,
    pub turns: Vec<Turn>,
    pub items: Vec<Item>,
    pub stats: ImportStats,
}

/// Reads T3 Code's orchestration-v2 projections from a copy of `state_db` (never the file
/// itself) and maps them onto Ochre's model.
pub fn read_t3(state_db: &Path) -> Result<ImportPlan, ImportError> {
    let dir = tempfile::tempdir()?;
    let db_copy = dir.path().join("statev2.sqlite");
    std::fs::copy(state_db, &db_copy)?;
    for suffix in ["-wal", "-shm"] {
        let sidecar = std::path::PathBuf::from(format!("{}{suffix}", state_db.display()));
        if sidecar.exists() {
            let target = dir.path().join(format!("statev2.sqlite{suffix}"));
            let _ = std::fs::copy(&sidecar, &target);
        }
    }

    let conn = Connection::open_with_flags(&db_copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    import_from(&conn)
}

/// Maps an already-open connection; tests use this against a synthetic database. Must only ever
/// see a copy of user data.
fn import_from(conn: &Connection) -> Result<ImportPlan, ImportError> {
    let mut import = Import {
        conn,
        plan: ImportPlan::default(),
        project_ids: BTreeMap::new(),
        thread_ids: BTreeMap::new(),
        fork_parents: BTreeMap::new(),
        pins: Vec::new(),
        turns: BTreeMap::new(),
    };
    import.projects()?;
    import.threads()?;
    import.turns()?;
    import.items()?;
    import.mark_imported_context();
    Ok(import.plan)
}

struct Import<'a> {
    conn: &'a Connection,
    plan: ImportPlan,
    project_ids: BTreeMap<String, ProjectId>,
    thread_ids: BTreeMap<String, ThreadId>,
    /// T3 child thread id -> T3 parent thread id, for `Thread::forked_from`.
    fork_parents: BTreeMap<String, String>,
    /// Pinned threads: id, T3's `pinOrderKey`, and when it was pinned.
    pins: Vec<(ThreadId, Option<String>, Millis)>,
    /// run_id -> (fresh turn id, fresh thread id).
    turns: BTreeMap<String, (TurnId, ThreadId)>,
}

impl Import<'_> {
    fn stats(&mut self) -> &mut ImportStats {
        &mut self.plan.stats
    }

    /// A thread with history but no provider session to resume starts its first turn here with
    /// that history as T3's "Imported context" handoff. One that carries its session resumes the
    /// provider's own conversation instead (T3's `importedNativeSession`).
    fn mark_imported_context(&mut self) {
        let with_history: std::collections::BTreeSet<&ThreadId> = self
            .plan
            .items
            .iter()
            .filter(|i| {
                matches!(
                    i.kind,
                    ItemKind::UserMessage { .. } | ItemKind::AssistantText { .. }
                )
            })
            .map(|i| &i.thread_id)
            .collect();
        for thread in &mut self.plan.threads {
            if thread.provider_session_id.is_none() && with_history.contains(&thread.id) {
                thread.pending_context = Some(ochre_core::PendingContext::Imported);
            }
        }
    }

    fn projects(&mut self) -> Result<(), ImportError> {
        // Older T3 databases lack the pin, archive and icon columns.
        let columns: Vec<String> = self
            .conn
            .prepare("SELECT name FROM pragma_table_info('projection_projects')")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<_, _>>()?;
        let column = |name: &str| {
            if columns.iter().any(|c| c == name) {
                name.to_owned()
            } else {
                "NULL".to_owned()
            }
        };
        let sql = format!(
            "SELECT project_id, title, workspace_root, created_at, {}, {}, {}, {}
             FROM projection_projects
             WHERE deleted_at IS NULL
             ORDER BY created_at, project_id",
            column("pinned_at"),
            column("archived_at"),
            column("project_icon_json"),
            column("favicon_path"),
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })?;
        for row in rows {
            let (id, title, root, created_at, pinned_at, archived_at, icon, favicon_path) = row?;
            if root.trim().is_empty() {
                self.stats().skip("project:empty-root");
                continue;
            }
            let project_id = ProjectId::new();
            self.project_ids.insert(id, project_id.clone());
            self.plan.projects.push(Project {
                id: project_id,
                name: title,
                root,
                created_at: parse_millis(&created_at).unwrap_or_default(),
                scripts: Vec::new(),
                pinned_at: pinned_at.as_deref().and_then(parse_millis),
                archived_at: archived_at.as_deref().and_then(parse_millis),
                icon: icon.and_then(|j| serde_json::from_str(&j).ok()),
                favicon_path: favicon_path.filter(|p| !p.trim().is_empty()),
                tracked_folders: Default::default(),
            });
            self.stats().projects_imported += 1;
        }
        Ok(())
    }

    fn threads(&mut self) -> Result<(), ImportError> {
        let mut stmt = self.conn.prepare(
            "SELECT thread_id, project_id, title, default_provider, runtime_mode, interaction_mode,
                    created_at, updated_at, archived_at, payload_json
             FROM orchestration_v2_projection_threads
             WHERE deleted_at IS NULL
             ORDER BY created_at, thread_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, String>(9)?,
            ))
        })?;
        for row in rows {
            let (
                t3_id,
                project_id,
                title,
                provider,
                runtime_mode,
                interaction_mode,
                created_at,
                updated_at,
                archived_at,
                payload,
            ) = row?;
            let Some(provider_kind) = map_provider(&provider) else {
                self.stats().skip("thread:provider-unsupported");
                continue;
            };
            let Some(project_id_new) = self.project_ids.get(&project_id).cloned() else {
                // The project was skipped (deleted or empty root), so the thread has no home.
                self.stats().skip("thread:project-skipped");
                continue;
            };
            let Ok(payload) = serde_json::from_str::<Value>(&payload) else {
                self.stats().skip("thread:unreadable-payload");
                continue;
            };

            let model = payload
                .get("modelSelection")
                .and_then(|m| m.get("model"))
                .and_then(Value::as_str)
                .and_then(normalize_model);
            // T3 keeps model options as [{id, value}]; Ochre keeps the same ids as strings.
            let model_options = payload
                .get("modelSelection")
                .and_then(|m| m.get("options"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|o| {
                    let id = o.get("id")?.as_str()?.to_owned();
                    let value = match o.get("value")? {
                        Value::String(v) => v.clone(),
                        Value::Bool(b) => b.to_string(),
                        other => other.to_string(),
                    };
                    Some((id, value))
                })
                .collect();
            let thread_id = ThreadId::new();
            let provider_session_id = self.provider_session_id(&t3_id, &provider)?;

            // T3 lists a thread only when `isListedThreadLineage` holds: subagents, side chats
            // (`/side`) and workflow steps live inside their parent and never in thread lists,
            // and Ochre has no such nesting yet. Fork threads keep their parent link (resolved
            // once every thread is mapped).
            let lineage = payload.get("lineage");
            let flag =
                |key: &str| lineage.and_then(|l| l.get(key)).and_then(Value::as_bool) == Some(true);
            let unlisted = if lineage
                .and_then(|l| l.get("relationshipToParent"))
                .and_then(Value::as_str)
                == Some("subagent")
            {
                Some("thread:subagent-internal")
            } else if flag("sideChat") {
                Some("thread:side-chat")
            } else if flag("workflowStep") {
                Some("thread:workflow-step")
            } else {
                None
            };
            if let Some(reason) = unlisted {
                self.stats().skip(reason);
                continue;
            }
            let parent_thread_id = payload
                .get("lineage")
                .and_then(|l| l.get("parentThreadId"))
                .and_then(Value::as_str)
                .filter(|_| {
                    payload
                        .get("lineage")
                        .and_then(|l| l.get("relationshipToParent"))
                        .and_then(Value::as_str)
                        == Some("fork")
                })
                .map(str::to_owned);

            self.thread_ids.insert(t3_id.clone(), thread_id.clone());
            if let Some(parent) = &parent_thread_id {
                self.fork_parents.insert(t3_id.clone(), parent.clone());
            }
            if payload.get("pinnedAt").is_some_and(|v| !v.is_null()) {
                let key = payload
                    .get("pinOrderKey")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let pinned_at = payload
                    .get("pinnedAt")
                    .and_then(Value::as_str)
                    .and_then(parse_millis)
                    .unwrap_or_default();
                self.pins.push((thread_id.clone(), key, pinned_at));
            }
            self.plan.threads.push(Thread {
                id: thread_id,
                project_id: project_id_new,
                title,
                provider: provider_kind,
                provider_instance: None,
                model,
                model_options,
                permission_mode: map_permission_mode(&runtime_mode, &interaction_mode),
                provider_session_id,
                provider_resume_at: None,
                provider_fork: false,
                parked_sessions: Vec::new(),
                set_aside: None,
                context_boundary: None,
                recover_context: false,
                pending_context: None,
                forked_from: None,
                track: Default::default(),
                worktree: t3_worktree(&payload),
                context: None,
                usage_limit: None,
                goal: None,
                shelf: t3_shelf(&payload),
                // T3's `toolOverrides` has the same shape, in camelCase.
                tool_overrides: payload
                    .get("toolOverrides")
                    .map(|v| ochre_core::ToolOverrides {
                        mcp_servers: serde_json::from_value(v["mcpServers"].clone())
                            .unwrap_or_default(),
                        skills: serde_json::from_value(v["skills"].clone()).unwrap_or_default(),
                    })
                    .unwrap_or_default(),
                delegated_from: None,
                provider_subagent: None,
                side_chat: None,
                workflow: None,
                pull_requests: t3_pull_requests(&payload),
                issues: Vec::new(),
                group: None,
                archived: archived_at.is_some(),
                created_at: parse_millis(&created_at).unwrap_or_default(),
                updated_at: parse_millis(&updated_at).unwrap_or_default(),
            });
            self.stats().threads_imported += 1;
        }

        // T3 orders pins by fractional string keys; keyless pins follow, oldest first.
        let mut pins = std::mem::take(&mut self.pins);
        pins.sort_by(|a, b| (a.1.is_none(), &a.1, a.2).cmp(&(b.1.is_none(), &b.1, b.2)));
        for (order, (id, _, _)) in pins.iter().enumerate() {
            if let Some(thread) = self.plan.threads.iter_mut().find(|t| &t.id == id) {
                thread.shelf.pin = Some(order as i64 * 1024);
            }
        }

        // Resolve fork parents now that every imported thread id is known.
        for (child_t3, parent_t3) in self.fork_parents.clone() {
            if let (Some(child), Some(parent)) = (
                self.thread_ids.get(&child_t3),
                self.thread_ids.get(&parent_t3),
            ) {
                for thread in &mut self.plan.threads {
                    if &thread.id == child {
                        thread.forked_from = Some(parent.clone());
                    }
                }
            }
        }
        Ok(())
    }

    /// The provider's own session/conversation id, so Ochre can resume the same provider
    /// conversation. Preferred sources, in order: the provider thread's native ref, the
    /// provider session id, the latest attempt's native thread id.
    fn provider_session_id(
        &self,
        thread_id: &str,
        provider: &str,
    ) -> Result<Option<String>, ImportError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload_json
             FROM orchestration_v2_projection_provider_threads
             WHERE thread_id = ?1 AND provider = ?2
             ORDER BY last_run_ordinal DESC",
        )?;
        let payloads: Vec<String> = stmt
            .query_map([thread_id, provider], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for payload in &payloads {
            let Ok(v) = serde_json::from_str::<Value>(payload) else {
                continue;
            };
            if let Some(native) = v
                .get("nativeThreadRef")
                .and_then(|r| r.get("nativeId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Ok(Some(native.to_owned()));
            }
        }

        let mut stmt = self.conn.prepare(
            "SELECT provider_session_id
             FROM orchestration_v2_projection_provider_sessions
             WHERE thread_id = ?1 AND provider_session_id IS NOT NULL
             ORDER BY updated_at DESC",
        )?;
        let sessions: Vec<String> = stmt
            .query_map([thread_id], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        if let Some(session) = sessions.first() {
            return Ok(Some(session.clone()));
        }

        let mut stmt = self.conn.prepare(
            "SELECT payload_json
             FROM orchestration_v2_projection_run_attempts
             WHERE thread_id = ?1
             ORDER BY attempt_ordinal DESC",
        )?;
        let attempts: Vec<String> = stmt
            .query_map([thread_id], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for payload in &attempts {
            let Ok(v) = serde_json::from_str::<Value>(payload) else {
                continue;
            };
            if let Some(native) = v
                .get("nativeThreadId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Ok(Some(native.to_owned()));
            }
        }
        Ok(None)
    }

    fn turns(&mut self) -> Result<(), ImportError> {
        // `runs` has no `started_at` column; it lives in the payload.
        let mut stmt = self.conn.prepare(
            "SELECT run_id, thread_id, status, requested_at, completed_at, payload_json
             FROM orchestration_v2_projection_runs
             ORDER BY thread_id, ordinal, run_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (run_id, thread_id, status, requested_at, completed_at, payload) = row?;
            let Some(new_thread_id) = self.thread_ids.get(&thread_id).cloned() else {
                // The thread was skipped; its runs are accounted for with it.
                self.stats().skip("turn:thread-skipped");
                continue;
            };
            if status == "rolled_back" {
                // Ochre cannot represent a rewound turn; importing it would break rollback
                // resume semantics.
                self.stats().skip("turn:rolled-back");
                continue;
            }
            let failure_message = if status == "failed" {
                Some(
                    self.error_message_for_run(&run_id)?
                        .unwrap_or_else(|| IMPORT_FAILURE_MESSAGE.to_owned()),
                )
            } else {
                None
            };
            let Some(turn_status) = map_turn_status(&status, failure_message) else {
                self.stats().skip(&format!("turn:unknown-status-{status}"));
                continue;
            };
            let started_at = serde_json::from_str::<Value>(&payload).ok().and_then(|v| {
                v.get("startedAt")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });

            let turn_id = TurnId::new();
            self.turns
                .insert(run_id, (turn_id.clone(), new_thread_id.clone()));
            self.plan.turns.push(Turn {
                id: turn_id,
                thread_id: new_thread_id,
                status: turn_status,
                created_at: parse_millis(&requested_at).unwrap_or_default(),
                started_at: started_at.and_then(|s| parse_millis(&s)),
                ended_at: completed_at.and_then(|s| parse_millis(&s)),
                // Checkpoints are not imported; Ochre snapshots its own.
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
                own_session: false,
            });
            self.stats().turns_imported += 1;
        }
        Ok(())
    }

    /// The message of the run's first `error` turn item, for `TurnStatus::Failed`.
    fn error_message_for_run(&self, run_id: &str) -> Result<Option<String>, ImportError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload_json
             FROM orchestration_v2_projection_turn_items
             WHERE run_id = ?1 AND type = 'error'
             ORDER BY ordinal, turn_item_id",
        )?;
        let payloads: Vec<String> = stmt
            .query_map([run_id], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for payload in &payloads {
            let Ok(v) = serde_json::from_str::<Value>(payload) else {
                continue;
            };
            if let Some(message) = v
                .get("failure")
                .and_then(|f| f.get("message"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Ok(Some(message.to_owned()));
            }
        }
        Ok(None)
    }

    fn items(&mut self) -> Result<(), ImportError> {
        // `turn_items` has no `started_at` column; it lives in the payload.
        let mut stmt = self.conn.prepare(
            "SELECT turn_item_id, run_id, type, status, payload_json, updated_at
             FROM orchestration_v2_projection_turn_items
             ORDER BY thread_id, ordinal, turn_item_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (t3_item_id, run_id, item_type, status, payload, updated_at) = row?;
            let Some((turn_id, thread_id)) =
                run_id.as_ref().and_then(|r| self.turns.get(r)).cloned()
            else {
                // Either the item is runless or its run/thread was skipped.
                let reason = if run_id.is_none() {
                    "item:no-turn"
                } else {
                    "item:turn-skipped"
                };
                self.stats().skip(reason);
                continue;
            };
            let Ok(payload) = serde_json::from_str::<Value>(&payload) else {
                self.stats().skip("item:unreadable-payload");
                continue;
            };
            let Some(kind) = map_item_kind(&t3_item_id, &item_type, &status, &payload) else {
                self.stats().skip(&format!("item:type-{item_type}"));
                continue;
            };
            let created_at = payload
                .get("startedAt")
                .and_then(Value::as_str)
                .and_then(parse_millis)
                .or_else(|| parse_millis(&updated_at))
                .unwrap_or_default();
            let kind_name = item_kind_name(&kind);
            self.plan.items.push(Item {
                id: ItemId::new(),
                thread_id,
                turn_id,
                kind,
                created_at,
            });
            *self.stats().items_by_kind.entry(kind_name).or_default() += 1;
            self.stats().items_imported += 1;
        }
        Ok(())
    }
}

/// T3's context handoff row as a "Context handoff" divider: its endpoints and strategy. The
/// history it carried went to T3's provider session, not to Ochre's, so it is marked delivered
/// and carries none. A handoff to or from a provider Ochre cannot run is skipped, as are
/// merge-back and checkpoint summaries.
fn imported_handoff(payload: &Value) -> Option<ItemKind> {
    use ochre_core::handoff::{
        ContextHandoff, HandoffDelivery, HandoffEndpoint, HandoffHistory, HandoffStrategy,
    };
    let strategy = match payload.get("strategy")?.as_str()? {
        "full_thread_summary" => HandoffStrategy::FullThreadSummary,
        "delta_since_target_last_seen" => HandoffStrategy::DeltaSinceTargetLastSeen,
        "manual_context" => HandoffStrategy::ManualContext,
        _ => return None,
    };
    let endpoint = |instance: &str, model: Option<&str>| {
        Some(HandoffEndpoint {
            provider: map_provider(instance)?,
            instance: None,
            model: model.and_then(normalize_model),
        })
    };
    let to = endpoint(
        payload.get("toProviderInstanceId")?.as_str()?,
        payload.get("toModel").and_then(Value::as_str),
    )?;
    let from = match payload
        .get("fromModelSelections")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        Some(selection) => endpoint(
            selection.get("instanceId")?.as_str()?,
            selection.get("model").and_then(Value::as_str),
        )?,
        None => match payload
            .get("fromProviderInstanceIds")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
        {
            Some(instance) => endpoint(instance, None)?,
            None => to.clone(),
        },
    };
    let at = payload
        .get("startedAt")
        .and_then(Value::as_str)
        .and_then(parse_millis)
        .unwrap_or_default();
    Some(ItemKind::Handoff {
        handoff: Box::new(ContextHandoff {
            title: payload
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Provider handoff")
                .to_owned(),
            strategy,
            from,
            to,
            covered_from: 0,
            covered_to: 0,
            covered_turns: Vec::new(),
            history: HandoffHistory::default(),
            summary: payload
                .get("summary")
                .and_then(Value::as_str)
                .map(str::to_owned),
            superseded: false,
            delivery: Some(HandoffDelivery {
                native_session: None,
                item_ids: Vec::new(),
                omitted_item_ids: Vec::new(),
                at,
            }),
        }),
    })
}

/// `claudeAgent` -> `ClaudeCode`, `opencode` -> `OpenCode`, `codex` -> `Codex`; anything else
/// Ochre cannot run.
fn map_provider(t3_provider: &str) -> Option<ProviderKind> {
    match t3_provider {
        "claudeAgent" => Some(ProviderKind::ClaudeCode),
        "opencode" => Some(ProviderKind::OpenCode),
        "codex" => Some(ProviderKind::Codex),
        _ => None,
    }
}

/// T3 runtime mode -> Ochre permission mode; T3's separate `plan` interaction mode maps to
/// [`PermissionMode::Plan`]. Unknown modes fall back to `Supervised` (the Ochre default).
fn map_permission_mode(runtime_mode: &str, interaction_mode: &str) -> PermissionMode {
    if interaction_mode == "plan" {
        return PermissionMode::Plan;
    }
    match runtime_mode {
        "auto-accept-edits" => PermissionMode::AcceptEdits,
        "full-access" => PermissionMode::FullAccess,
        _ => PermissionMode::Supervised,
    }
}

/// A run still going in T3 at import time was cut off there: `Interrupted` ("Stopped"), not a
/// failure. A rewound run has no Ochre status.
fn map_turn_status(run_status: &str, failure_message: Option<String>) -> Option<TurnStatus> {
    match run_status {
        "completed" => Some(TurnStatus::Completed),
        "interrupted" | "cancelled" => Some(TurnStatus::Interrupted),
        "failed" => Some(TurnStatus::Failed {
            message: failure_message.unwrap_or_else(|| IMPORT_FAILURE_MESSAGE.to_owned()),
        }),
        "running" | "queued" => Some(TurnStatus::Interrupted),
        _ => None,
    }
}

fn item_kind_name(kind: &ItemKind) -> &'static str {
    match kind {
        ItemKind::UserMessage { .. } => "user-message",
        ItemKind::AssistantText { .. } => "assistant-text",
        ItemKind::Reasoning { .. } => "reasoning",
        ItemKind::ToolCall { .. } => "tool-call",
        ItemKind::Error { .. } => "error",
        ItemKind::ProposedPlan { .. } => "proposed-plan",
        ItemKind::Compaction { .. } => "compaction",
        ItemKind::ProviderRetry { .. } => "provider-retry",
        ItemKind::NewSession => "new-session",
        ItemKind::Notice { .. } => "notice",
        ItemKind::NoticeMessage { .. } => "notice-message",
        ItemKind::McpSignIn { .. } => "mcp-sign-in",
        ItemKind::Interrupt { .. } => "interrupt",
        ItemKind::Handoff { .. } => "handoff",
        ItemKind::SecretRequest { .. } => "secret-request",
    }
}

/// The `type`-specific fields of a T3 turn item become a Ochre [`ItemKind`]; anything Ochre
/// cannot represent (checkpoints, approvals, subagent internals, notifications, ...) is `None`.
/// `t3_item_id` is the tool-call id fallback when the payload carries no id.
fn map_item_kind(
    t3_item_id: &str,
    item_type: &str,
    status: &str,
    payload: &Value,
) -> Option<ItemKind> {
    let failed = status == "failed";
    let call_id = || -> String {
        payload
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(t3_item_id)
            .to_owned()
    };
    match item_type {
        "user_message" => Some(ItemKind::UserMessage {
            text: link_attachments(&payload_text(payload), payload),
        }),
        "assistant_message" => Some(ItemKind::AssistantText {
            text: payload_text(payload),
        }),
        "reasoning" => Some(ItemKind::Reasoning {
            text: payload_text(payload),
        }),
        "error" => Some(ItemKind::Error {
            message: payload
                .get("failure")
                .and_then(|f| f.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(IMPORT_FAILURE_MESSAGE)
                .to_owned(),
        }),
        "command_execution" => Some(ItemKind::ToolCall {
            call_id: call_id(),
            name: "command".to_owned(),
            input: payload_str(&payload["input"]),
            output: payload
                .get("output")
                .and_then(Value::as_str)
                .map(str::to_owned),
            is_error: failed
                || payload
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .is_some_and(|c| c != 0),
        }),
        "dynamic_tool" => Some(ItemKind::ToolCall {
            call_id: call_id(),
            name: payload
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_owned(),
            input: payload_str(&payload["input"]),
            output: payload_output(payload),
            is_error: failed,
        }),
        "file_change" => Some(ItemKind::ToolCall {
            call_id: call_id(),
            name: "file_change".to_owned(),
            input: payload_str(&payload["fileName"]),
            output: payload
                .get("diffStr")
                .and_then(Value::as_str)
                .map(str::to_owned),
            is_error: failed,
        }),
        "file_search" => Some(ItemKind::ToolCall {
            call_id: call_id(),
            name: "file_search".to_owned(),
            input: payload_str(&payload["pattern"]),
            output: None,
            is_error: failed,
        }),
        "handoff" => imported_handoff(payload),
        "web_search" => Some(ItemKind::ToolCall {
            call_id: call_id(),
            name: "web_search".to_owned(),
            input: payload.get("patterns").cloned().unwrap_or(Value::Null),
            output: None,
            is_error: failed,
        }),
        _ => None,
    }
}

/// T3 writes composer references as `[label](t3-context://v1/<kind>/<contextId>)` and keeps
/// the file behind each in `context.records`. Those links become `attachment:<file>`, the file's
/// name in T3's (and, once copied, Ochre's) attachments folder; references without a file stay.
pub fn link_attachments(text: &str, payload: &Value) -> String {
    let Some(records) = payload
        .pointer("/context/records")
        .and_then(Value::as_array)
    else {
        return text.to_owned();
    };
    let mut out = text.to_owned();
    for record in records {
        let (Some(context), Some(attachment)) = (
            record.get("contextId").and_then(Value::as_str),
            record.get("attachmentId").and_then(Value::as_str),
        ) else {
            continue;
        };
        let file = format!("{attachment}.{}", attachment_extension(record));
        for kind in ["image", "file"] {
            out = out.replace(
                &format!("](t3-context://v1/{kind}/{context})"),
                &format!("]({ATTACHMENT_SCHEME}{file})"),
            );
        }
    }
    out
}

/// The scheme imported message links use for files in the attachments folder.
pub const ATTACHMENT_SCHEME: &str = "attachment:";

fn attachment_extension(record: &Value) -> String {
    let mime = record.get("mimeType").and_then(Value::as_str).unwrap_or("");
    let by_mime = match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    };
    by_mime.map(str::to_owned).unwrap_or_else(|| {
        record
            .get("name")
            .and_then(Value::as_str)
            .and_then(|n| n.rsplit_once('.'))
            .map_or_else(|| "bin".to_owned(), |(_, ext)| ext.to_lowercase())
    })
}

/// The attachment files imported messages link to, by name.
pub fn linked_attachments(plan: &ImportPlan) -> Vec<String> {
    let mut files = Vec::new();
    for item in &plan.items {
        let ItemKind::UserMessage { text } = &item.kind else {
            continue;
        };
        for part in text.split(&format!("]({ATTACHMENT_SCHEME}")).skip(1) {
            if let Some(file) = part.split(')').next()
                && !file.is_empty()
                && !file.contains(['/', '\\'])
                && !files.iter().any(|f| f == file)
            {
                files.push(file.to_owned());
            }
        }
    }
    files
}

/// A missing or empty text field imports as an empty string; Ochre keeps the row order anyway.
fn payload_text(payload: &Value) -> String {
    payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// T3 stores tool input as a string that may itself hold JSON; keep structured JSON when it
/// parses, otherwise the raw string.
fn payload_str(value: &Value) -> Value {
    match value.as_str() {
        Some(s) => match serde_json::from_str::<Value>(s) {
            Ok(json @ (Value::Object(_) | Value::Array(_))) => json,
            _ => Value::String(s.to_owned()),
        },
        None => value.clone(),
    }
}

/// A tool's output as text: T3 stores whatever the tool answered, often a list of text blocks.
fn payload_output(payload: &Value) -> Option<String> {
    let output = payload.get("output").filter(|v| !v.is_null())?;
    if let Some(text) = output.as_str() {
        return Some(text.to_owned());
    }
    let blocks = output.get("content").unwrap_or(output).as_array();
    let texts: Option<Vec<&str>> =
        blocks.and_then(|blocks| blocks.iter().map(|b| b.get("text")?.as_str()).collect());
    match texts {
        Some(texts) if !texts.is_empty() => Some(texts.join("\n")),
        _ => serde_json::to_string_pretty(output).ok(),
    }
}

fn normalize_model(model: &str) -> Option<String> {
    let model = model.trim();
    (!model.is_empty() && !model.eq_ignore_ascii_case("default")).then(|| model.to_owned())
}

/// Millis since the epoch from an ISO 8601 timestamp (`YYYY-MM-DDTHH:MM:SS[.fff][Z|±HH[:MM]]`).
/// Hand-rolled so the importer needs no extra dependency.
/// T3's settle and snooze state (`settledOverride`, `settledAt`, `unsettledAt`,
/// `snoozedUntil`); pins are ordered once every thread is read.
/// The folder of its own a thread works in: a Git worktree, or without a branch the folder of a
/// thread without a project. The provider keeps its conversation by folder, so the thread can only
/// go on in the same one. It stays T3's: Ochre removes no folder outside its own.
fn t3_worktree(payload: &Value) -> Option<WorktreeRef> {
    let text = |key: &str| payload.get(key).and_then(Value::as_str).unwrap_or_default();
    let path = text("worktreePath").trim();
    (!path.is_empty()).then(|| WorktreeRef {
        path: path.to_owned(),
        branch: text("branch").to_owned(),
        base_ref: String::new(),
        task_folder: None,
    })
}

/// The linked pull requests, without T3's watches: two apps would answer the same news.
fn t3_pull_requests(payload: &Value) -> Vec<PullRequestLink> {
    let links = payload.get("pullRequests").and_then(Value::as_array);
    links
        .into_iter()
        .flatten()
        .filter(|l| l["source"] != "stack-dismissed")
        .filter_map(|l| {
            let text = |v: &Value| v.as_str().map(str::to_owned);
            Some(PullRequestLink {
                url: text(&l["url"])?,
                host: text(&l["host"])?,
                repository: text(&l["repository"])?,
                number: l["number"].as_u64()?,
                linked_at: l["linkedAt"]
                    .as_str()
                    .and_then(parse_millis)
                    .unwrap_or_default(),
                state: text(&l["snapshot"]["state"]),
                title: text(&l["snapshot"]["title"]),
                watch: None,
                ended_watch: None,
            })
        })
        .collect()
}

fn t3_shelf(payload: &Value) -> ochre_core::Shelf {
    let at = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .and_then(parse_millis)
    };
    let mut shelf = ochre_core::Shelf::default();
    match payload.get("settledOverride").and_then(Value::as_str) {
        Some("settled") => shelf.settled_at = at("settledAt").or(Some(0)),
        Some("active") => shelf.unsettled_at = at("unsettledAt"),
        _ => {}
    }
    if let Some(until) = payload.get("snoozedUntil").and_then(Value::as_str) {
        // T3's indefinite snooze is the year 9999.
        let until = (!until.starts_with("9999"))
            .then(|| parse_millis(until))
            .flatten();
        shelf.snooze = Some(ochre_core::Snooze {
            until,
            at: at("snoozedAt"),
        });
        shelf.settled_at = None;
    }
    shelf
}

fn parse_millis(s: &str) -> Option<Millis> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let digits = |from: usize, to: usize| s.get(from..to)?.parse::<i64>().ok();
    let year = digits(0, 4)?;
    let month = digits(5, 7)?;
    let day = digits(8, 10)?;
    let hour = digits(11, 13)?;
    let minute = digits(14, 16)?;
    let second = digits(17, 19)?;
    if b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }

    let mut idx = 19;
    let mut millis = 0;
    if b.get(idx) == Some(&b'.') {
        let start = idx + 1;
        let mut end = start;
        while end < b.len() && b[end].is_ascii_digit() {
            end += 1;
        }
        let frac = s.get(start..end)?;
        if !frac.is_empty() {
            let mut padded = frac.to_owned();
            while padded.len() < 3 {
                padded.push('0');
            }
            millis = padded.get(0..3)?.parse().ok()?;
        }
        idx = end;
    }

    let offset_minutes = match b.get(idx) {
        None | Some(b'Z') => 0,
        Some(&sign @ (b'+' | b'-')) => {
            let hours = digits(idx + 1, idx + 3)?;
            let minutes = if b.len() >= idx + 6 {
                digits(idx + 4, idx + 6)?
            } else {
                0
            };
            let magnitude = hours * 60 + minutes;
            if sign == b'+' { magnitude } else { -magnitude }
        }
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    Some(((days * 24 + hour) * 60 + minute - offset_minutes) * 60_000 + second * 1000 + millis)
}

/// Days since 1970-01-01 from a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests;
