//! Tests against a synthetic T3-shaped SQLite database built with the DDL of T3's migrations.
//! The real database is never used here; the ignored smoke test imports a copy and asserts
//! counts only.

use rusqlite::Connection;
use serde_json::{Value, json};

use crate::{parse_millis, read_t3, t3_shelf};
use ochre_core::ItemKind;
use ochre_core::PermissionMode;
use ochre_core::ProviderKind;
use ochre_core::TurnStatus;

/// DDL for the tables the importer reads, copied from T3's migrations
/// (`005_Projections.ts`, `055_OrchestrationV2.ts`).
const DDL: &[&str] = &[
    "CREATE TABLE projection_projects (
        project_id TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        workspace_root TEXT NOT NULL,
        default_model TEXT,
        scripts_json TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT
    )",
    "CREATE TABLE orchestration_v2_projection_threads (
        thread_id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL,
        title TEXT NOT NULL,
        default_provider TEXT NOT NULL,
        runtime_mode TEXT NOT NULL,
        interaction_mode TEXT NOT NULL,
        active_provider_thread_id TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        archived_at TEXT,
        deleted_at TEXT,
        payload_json TEXT NOT NULL
    )",
    "CREATE TABLE orchestration_v2_projection_runs (
        run_id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL,
        provider TEXT NOT NULL,
        provider_thread_id TEXT,
        status TEXT NOT NULL,
        requested_at TEXT NOT NULL,
        completed_at TEXT,
        payload_json TEXT NOT NULL
    )",
    "CREATE TABLE orchestration_v2_projection_run_attempts (
        attempt_id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL,
        run_id TEXT NOT NULL,
        attempt_ordinal INTEGER NOT NULL,
        root_node_id TEXT NOT NULL,
        provider TEXT NOT NULL,
        provider_thread_id TEXT NOT NULL,
        provider_turn_id TEXT,
        status TEXT NOT NULL,
        payload_json TEXT NOT NULL
    )",
    "CREATE TABLE orchestration_v2_projection_provider_sessions (
        provider_session_id TEXT PRIMARY KEY,
        thread_id TEXT,
        provider TEXT NOT NULL,
        status TEXT NOT NULL,
        model TEXT,
        updated_at TEXT NOT NULL,
        payload_json TEXT NOT NULL
    )",
    "CREATE TABLE orchestration_v2_projection_provider_threads (
        provider_thread_id TEXT PRIMARY KEY,
        thread_id TEXT,
        owner_node_id TEXT,
        provider TEXT NOT NULL,
        provider_session_id TEXT,
        status TEXT NOT NULL,
        first_run_ordinal INTEGER,
        last_run_ordinal INTEGER,
        updated_at TEXT NOT NULL,
        payload_json TEXT NOT NULL
    )",
    "CREATE TABLE orchestration_v2_projection_turn_items (
        turn_item_id TEXT PRIMARY KEY,
        thread_id TEXT NOT NULL,
        run_id TEXT,
        node_id TEXT,
        provider_thread_id TEXT,
        provider_turn_id TEXT,
        parent_item_id TEXT,
        ordinal INTEGER NOT NULL,
        type TEXT NOT NULL,
        status TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        payload_json TEXT NOT NULL
    )",
];

fn fixture_db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("temp dir");
    let conn = Connection::open(dir.path().join("statev2.sqlite")).expect("open fixture db");
    for ddl in DDL {
        conn.execute(ddl, []).expect("create table");
    }
    (dir, conn)
}

fn ts(s: &str) -> String {
    format!("{s}T12:00:00.000Z")
}

#[test]
fn timestamps_parse_to_millis() {
    assert_eq!(crate::parse_millis("1970-01-01T00:00:00.000Z"), Some(0));
    assert_eq!(
        crate::parse_millis("2026-11-29T00:00:00.500Z"),
        Some(1_795_910_400_500)
    );
    // No fraction, +02:00 offset.
    assert_eq!(
        crate::parse_millis("2026-11-29T12:00:00+02:00"),
        Some(1_795_946_400_000)
    );
    assert_eq!(crate::parse_millis("not a date"), None);
    assert_eq!(crate::parse_millis(""), None);
}

#[test]
fn provider_and_status_mappings() {
    assert_eq!(
        crate::map_provider("claudeAgent"),
        Some(ProviderKind::ClaudeCode)
    );
    assert_eq!(
        crate::map_provider("opencode"),
        Some(ProviderKind::OpenCode)
    );
    assert_eq!(crate::map_provider("codex"), Some(ProviderKind::Codex));
    assert_eq!(crate::map_provider("gemini"), None);

    assert!(matches!(
        crate::map_turn_status("completed", None),
        Some(TurnStatus::Completed)
    ));
    assert!(matches!(
        crate::map_turn_status("interrupted", None),
        Some(TurnStatus::Interrupted)
    ));
    assert!(matches!(
        crate::map_turn_status("cancelled", None),
        Some(TurnStatus::Interrupted)
    ));
    assert!(matches!(
        crate::map_turn_status("running", None),
        Some(TurnStatus::Interrupted)
    ));
    assert_eq!(crate::map_turn_status("rolled_back", None), None);
}

#[test]
fn imports_synthetic_t3_database() {
    let (_dir, conn) = fixture_db();

    // Projects: one valid, one deleted, one with an empty root.
    conn.execute(
        "INSERT INTO projection_projects VALUES ('p1', 'Alpha', 'C:/work/alpha', NULL, '[]', ?, ?, NULL)",
        [ts("2026-01-01"), ts("2026-01-01")],
    )
    .expect("insert project");
    conn.execute(
        "INSERT INTO projection_projects VALUES ('p2', 'Gone', 'C:/work/gone', NULL, '[]', ?, ?, '2026-01-02T00:00:00.000Z')",
        [ts("2026-01-01"), ts("2026-01-01")],
    )
    .expect("insert project");
    conn.execute(
        "INSERT INTO projection_projects VALUES ('p3', 'Empty', '', NULL, '[]', ?, ?, NULL)",
        [ts("2026-01-01"), ts("2026-01-01")],
    )
    .expect("insert project");

    let thread_payload = r#"{
        "id": "t1",
        "worktreePath": "C:/t3/worktrees/app/fix",
        "branch": "fix",
        "pullRequests": [
            { "host": "github.com", "repository": "o/r", "number": 7, "source": "agent",
              "url": "https://github.com/o/r/pull/7", "linkedAt": "2026-02-01T12:00:00.000Z",
              "snapshot": { "state": "open", "title": "Fix" }, "stack": null,
              "watch": { "startedAt": "2026-02-01T12:00:00.000Z" } },
            { "host": "github.com", "repository": "o/r", "number": 8, "source": "stack-dismissed",
              "url": "https://github.com/o/r/pull/8", "linkedAt": "2026-02-01T12:00:00.000Z",
              "snapshot": null, "stack": null }
        ],
        "modelSelection": { "instanceId": "i", "model": "claude-sonnet-4-5" }
    }"#;
    let thread_payload_plain = r#"{ "id": "t2" }"#;

    // Threads: claude (archived, model), opencode (plan mode), unsupported provider, deleted,
    // and one under a deleted project.
    let insert_thread = |id: &str,
                         project: &str,
                         provider: &str,
                         runtime: &str,
                         interaction: &str,
                         archived: Option<&str>,
                         payload: &str| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads
             (thread_id, project_id, title, default_provider, runtime_mode, interaction_mode, created_at, updated_at, archived_at, deleted_at, payload_json)
             VALUES (?1, ?2, 'Thread ' || ?1, ?3, ?4, ?5, ?6, ?6, ?7, NULL, ?8)",
            rusqlite::params![id, project, provider, runtime, interaction, ts("2026-02-01"), archived, payload],
        )
        .expect("insert thread");
    };
    insert_thread(
        "t1",
        "p1",
        "claudeAgent",
        "auto-accept-edits",
        "default",
        Some("2026-02-02T00:00:00.000Z"),
        thread_payload,
    );
    insert_thread(
        "t2",
        "p1",
        "opencode",
        "full-access",
        "plan",
        None,
        thread_payload_plain,
    );
    insert_thread(
        "t3",
        "p1",
        "gemini",
        "full-access",
        "default",
        None,
        thread_payload_plain,
    );
    insert_thread(
        "t4",
        "p1",
        "claudeAgent",
        "full-access",
        "default",
        None,
        thread_payload_plain,
    );
    insert_thread(
        "t5",
        "p2",
        "claudeAgent",
        "full-access",
        "default",
        None,
        thread_payload_plain,
    );
    // T3 never lists these (`isListedThreadLineage`), so neither does the import.
    insert_thread(
        "t6",
        "p1",
        "claudeAgent",
        "full-access",
        "default",
        None,
        r#"{"lineage":{"parentThreadId":"t1","relationshipToParent":null,"rootThreadId":"t1","sideChat":true}}"#,
    );
    insert_thread(
        "t7",
        "p1",
        "claudeAgent",
        "full-access",
        "default",
        None,
        r#"{"lineage":{"parentThreadId":"t1","relationshipToParent":"subagent","rootThreadId":"t1"}}"#,
    );
    conn.execute(
        "UPDATE orchestration_v2_projection_threads SET deleted_at = '2026-02-03T00:00:00.000Z' WHERE thread_id = 't4'",
        [],
    )
    .expect("delete thread");

    // The provider conversation id, kept so Ochre can resume the thread.
    conn.execute(
        "INSERT INTO orchestration_v2_projection_provider_threads
         (provider_thread_id, thread_id, provider, provider_session_id, status, first_run_ordinal, last_run_ordinal, updated_at, payload_json)
         VALUES ('pt1', 't1', 'claudeAgent', NULL, 'active', 1, 2, ?,
                 '{\"nativeThreadRef\": {\"driver\": \"claudeAgent\", \"nativeId\": \"claude-session-1\", \"strength\": \"direct\"}}')",
        [ts("2026-02-02")],
    )
    .expect("insert provider thread");

    let insert_run = |run: &str,
                      thread: &str,
                      ordinal: i64,
                      status: &str,
                      started: Option<&str>,
                      completed: Option<&str>| {
        let payload = match started {
            Some(at) => format!(r#"{{ "startedAt": "{at}" }}"#),
            None => "{}".to_owned(),
        };
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs
             (run_id, thread_id, ordinal, provider, status, requested_at, completed_at, payload_json)
             VALUES (?1, ?2, ?3, 'claudeAgent', ?4, ?5, ?6, ?7)",
            rusqlite::params![run, thread, ordinal, status, ts("2026-02-04"), completed, payload],
        )
        .expect("insert run");
    };
    insert_run(
        "r1",
        "t1",
        1,
        "completed",
        Some("2026-02-04T12:00:00.000Z"),
        Some("2026-02-04T13:00:00.000Z"),
    );
    insert_run(
        "r2",
        "t1",
        2,
        "failed",
        Some("2026-02-04T12:00:00.000Z"),
        Some("2026-02-04T14:00:00.000Z"),
    );
    insert_run(
        "r3",
        "t1",
        3,
        "rolled_back",
        Some("2026-02-04T12:00:00.000Z"),
        Some("2026-02-04T15:00:00.000Z"),
    );
    insert_run(
        "r4",
        "t1",
        4,
        "running",
        Some("2026-02-04T12:00:00.000Z"),
        None,
    );
    insert_run(
        "r5",
        "t2",
        1,
        "completed",
        Some("2026-02-04T12:00:00.000Z"),
        Some("2026-02-04T16:00:00.000Z"),
    );

    let insert_item = |item: &str,
                       run: Option<&str>,
                       ordinal: i64,
                       item_type: &str,
                       status: &str,
                       payload: &str| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_turn_items
             (turn_item_id, thread_id, run_id, ordinal, type, status, updated_at, payload_json)
             VALUES (?1, 't1', ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                item,
                run,
                ordinal,
                item_type,
                status,
                ts("2026-02-04"),
                payload
            ],
        )
        .expect("insert item");
    };
    insert_item(
        "i1",
        Some("r1"),
        1,
        "user_message",
        "completed",
        r#"{ "text": "hello", "id": "i1" }"#,
    );
    insert_item(
        "i2",
        Some("r1"),
        2,
        "reasoning",
        "completed",
        r#"{ "text": "thinking", "id": "i2" }"#,
    );
    insert_item(
        "i3",
        Some("r1"),
        3,
        "command_execution",
        "completed",
        r#"{ "input": "cargo build", "output": "done", "exitCode": 0, "id": "i3" }"#,
    );
    insert_item(
        "i4",
        Some("r1"),
        4,
        "dynamic_tool",
        "completed",
        r#"{ "toolName": "mcp__tools__fetch", "input": "{\"path\": \"src/lib.rs\"}", "output": "ok", "id": "i4" }"#,
    );
    insert_item(
        "i5",
        Some("r1"),
        5,
        "assistant_message",
        "completed",
        r#"{ "text": "hi", "id": "i5" }"#,
    );
    insert_item(
        "i6",
        Some("r1"),
        6,
        "file_change",
        "completed",
        r#"{ "fileName": "a.rs", "diffStr": "-old\n+new", "id": "i6" }"#,
    );
    insert_item("i7", Some("r1"), 7, "checkpoint", "completed", r#"{}"#);
    insert_item(
        "i8",
        Some("r2"),
        8,
        "error",
        "failed",
        r#"{ "failure": { "message": "boom" } }"#,
    );
    insert_item("i9", Some("r2"), 9, "notification", "completed", r#"{}"#);
    insert_item(
        "i10",
        Some("r3"),
        10,
        "user_message",
        "completed",
        r#"{ "text": "rolled away" }"#,
    );
    insert_item(
        "i11",
        None,
        11,
        "user_message",
        "completed",
        r#"{ "text": "runless" }"#,
    );
    insert_item(
        "i12",
        Some("r4"),
        12,
        "command_execution",
        "running",
        r#"{ "input": "wait", "exitCode": null }"#,
    );
    insert_item(
        "i13",
        Some("r1"),
        13,
        "command_execution",
        "failed",
        r#"{ "input": "oops", "exitCode": 2, "id": "i13" }"#,
    );

    let plan = crate::import_from(&conn).expect("import");

    // Projects: only the live one with a root.
    assert_eq!(plan.projects.len(), 1);
    assert_eq!(
        plan.projects[0].id.as_str(),
        plan.threads[0].project_id.as_str()
    );

    // Threads: claude + opencode; gemini, deleted, and project-skipped are out.
    assert_eq!(plan.threads.len(), 2);
    let claude = &plan.threads[0];
    assert_eq!(claude.provider, ProviderKind::ClaudeCode);
    assert_eq!(claude.model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(claude.permission_mode, PermissionMode::AcceptEdits);
    assert!(claude.archived);
    assert_eq!(
        claude.provider_session_id.as_deref(),
        Some("claude-session-1")
    );
    assert_eq!(claude.created_at, 1_769_947_200_000);
    let folder = claude.worktree.as_ref().expect("its own folder");
    assert_eq!(
        (folder.path.as_str(), folder.branch.as_str()),
        ("C:/t3/worktrees/app/fix", "fix")
    );
    assert_eq!(claude.pull_requests.len(), 1, "not the one taken off");
    let link = &claude.pull_requests[0];
    assert_eq!((link.number, link.state.as_deref()), (7, Some("open")));
    assert!(link.watch.is_none(), "T3 may still watch it");
    let opencode = &plan.threads[1];
    assert_eq!(opencode.provider, ProviderKind::OpenCode);
    assert!(!opencode.archived && opencode.worktree.is_none());
    assert_eq!(opencode.permission_mode, PermissionMode::Plan);

    // Turns: completed, failed (with the error item's message), open-as-failed, and t2's.
    assert_eq!(plan.turns.len(), 4);
    let statuses: Vec<&TurnStatus> = plan.turns.iter().map(|t| &t.status).collect();
    assert!(matches!(statuses[0], TurnStatus::Completed));
    assert!(matches!(statuses[1], TurnStatus::Failed { message } if message == "boom"));
    assert!(
        matches!(statuses[2], TurnStatus::Interrupted),
        "a running T3 run was cut off"
    );
    assert!(matches!(statuses[3], TurnStatus::Completed));
    let r1 = &plan.turns[0];
    assert_eq!(r1.created_at, 1_770_206_400_000);
    assert_eq!(r1.started_at, Some(1_770_206_400_000));
    assert_eq!(r1.ended_at, Some(1_770_210_000_000));
    assert!(r1.checkpoint_before.is_none() && r1.checkpoint_after.is_none());
    assert_eq!(plan.turns[2].ended_at, None, "the open run never ended");

    // Items in ordinal order; unsupported types and skipped turns are out.
    assert_eq!(plan.items.len(), 9);
    let kinds: Vec<&ItemKind> = plan.items.iter().map(|i| &i.kind).collect();
    assert!(matches!(kinds[0], ItemKind::UserMessage { text } if text == "hello"));
    assert!(matches!(kinds[1], ItemKind::Reasoning { .. }));
    assert!(matches!(
        kinds[2],
        ItemKind::ToolCall { name, is_error: false, .. } if name == "command"
    ));
    assert!(matches!(
        kinds[3],
        ItemKind::ToolCall { name, is_error: false, .. } if name == "mcp__tools__fetch"
    ));
    assert!(matches!(kinds[4], ItemKind::AssistantText { .. }));
    assert!(matches!(kinds[5], ItemKind::ToolCall { name, .. } if name == "file_change"));
    assert!(matches!(kinds[6], ItemKind::Error { message } if message == "boom"));
    assert!(matches!(
        kinds[7],
        ItemKind::ToolCall {
            is_error: false,
            ..
        }
    ));
    assert!(matches!(
        kinds[8],
        ItemKind::ToolCall { is_error: true, .. }
    ));
    if let ItemKind::ToolCall {
        call_id,
        input,
        output,
        ..
    } = &plan.items[2].kind
    {
        assert_eq!(call_id, "i3");
        assert_eq!(input, &Value::String("cargo build".to_owned()));
        assert_eq!(output.as_deref(), Some("done"));
    } else {
        panic!("item 2 should be a tool call");
    }
    if let ItemKind::ToolCall { input, output, .. } = &plan.items[3].kind {
        let expected = serde_json::json!({ "path": "src/lib.rs" });
        assert_eq!(input, &expected, "JSON tool input is preserved as JSON");
        assert_eq!(output.as_deref(), Some("ok"));
    } else {
        panic!("item 3 should be a tool call");
    }
    // Every item hangs off its run's fresh turn: r1's items, then r2's error, r4's open one,
    // and r1's failing command last.
    let turn_ids: Vec<_> = plan.turns.iter().map(|t| t.id.clone()).collect();
    let turn_of = |index: usize| plan.items[index].turn_id.clone();
    for item in &plan.items {
        assert!(turn_ids.contains(&item.turn_id));
    }
    assert_eq!(turn_of(0), turn_ids[0]);
    assert_eq!(turn_of(6), turn_ids[1]);
    assert_eq!(turn_of(7), turn_ids[2]);
    assert_eq!(turn_of(8), turn_ids[0]);

    // Stats: every skipped row is accounted for.
    let stats = &plan.stats;
    assert_eq!(stats.projects_imported, 1);
    assert_eq!(stats.threads_imported, 2);
    assert_eq!(stats.turns_imported, 4);
    assert_eq!(stats.items_imported, 9);
    let skipped = &stats.skipped;
    assert_eq!(skipped.get("project:empty-root"), Some(&1));
    assert_eq!(skipped.get("thread:provider-unsupported"), Some(&1));
    assert_eq!(skipped.get("thread:project-skipped"), Some(&1));
    assert_eq!(skipped.get("thread:side-chat"), Some(&1));
    assert_eq!(skipped.get("thread:subagent-internal"), Some(&1));
    assert_eq!(skipped.get("turn:rolled-back"), Some(&1));
    assert_eq!(skipped.get("item:no-turn"), Some(&1));
    assert_eq!(skipped.get("item:turn-skipped"), Some(&1));
    assert_eq!(skipped.get("item:type-checkpoint"), Some(&1));
    assert_eq!(skipped.get("item:type-notification"), Some(&1));
    assert_eq!(stats.items_by_kind.get("user-message"), Some(&1));
    assert_eq!(stats.items_by_kind.get("reasoning"), Some(&1));
    assert_eq!(stats.items_by_kind.get("assistant-text"), Some(&1));
    assert_eq!(stats.items_by_kind.get("tool-call"), Some(&5));
    assert_eq!(stats.items_by_kind.get("error"), Some(&1));
}

/// Imports a fresh copy of the real T3 database and asserts counts only. Never opens the
/// original in place, never prints or saves content. Run explicitly:
/// `cargo test -p ochre-import -- --ignored --nocapture smoke`
#[test]
#[ignore = "imports a copy of the real T3 database; run explicitly"]
fn smoke_import_real_database_counts_only() {
    let source = std::env::var_os("T3_STATE_DB")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| std::path::PathBuf::from(h).join(".t3/userdata/statev2.sqlite"))
        })
        .unwrap_or_default();
    let source = source.as_path();
    assert!(
        source.exists(),
        "source database not found at {}",
        source.display()
    );

    let plan = read_t3(source).expect("import from a copy of the real database");
    let stats = &plan.stats;
    println!("projects_imported={}", stats.projects_imported);
    println!("threads_imported={}", stats.threads_imported);
    println!("turns_imported={}", stats.turns_imported);
    println!("items_imported={}", stats.items_imported);
    for (kind, count) in &stats.items_by_kind {
        println!("items_kind_{kind}={count}");
    }
    for (reason, count) in &stats.skipped {
        println!("skipped_{reason}={count}");
    }
    assert!(stats.projects_imported > 0);
    assert!(stats.threads_imported > 0);
    assert!(stats.turns_imported > 0);
    assert!(stats.items_imported > 0);
}

#[test]
fn composer_references_link_to_their_attachment_files() {
    let payload = serde_json::json!({
        "context": { "records": [{
            "contextId": "image_1",
            "attachmentId": "thread-abc",
            "mimeType": "image/png",
            "name": "image.png"
        }]}
    });
    let text =
        "see ![image.png](t3-context://v1/image/image_1) and [x](t3-context://v1/image/gone)";
    let linked = crate::link_attachments(text, &payload);
    assert_eq!(
        linked,
        "see ![image.png](attachment:thread-abc.png) and [x](t3-context://v1/image/gone)"
    );
}

#[test]
fn t3_settle_and_snooze_state_comes_across() {
    let shelf = |json: &str| t3_shelf(&serde_json::from_str(json).expect("json"));
    let settled = shelf(r#"{"settledOverride":"settled","settledAt":"2026-02-02T00:00:00.000Z"}"#);
    assert_eq!(settled.settled_at, parse_millis("2026-02-02T00:00:00.000Z"));
    let active = shelf(r#"{"settledOverride":"active","unsettledAt":"2026-02-03T00:00:00.000Z"}"#);
    assert_eq!(active.settled_at, None);
    assert_eq!(
        active.unsettled_at,
        parse_millis("2026-02-03T00:00:00.000Z")
    );
    let forever = shelf(r#"{"snoozedUntil":"9999-12-31T23:59:59.000Z"}"#);
    assert_eq!(
        forever.snooze,
        Some(ochre_core::Snooze {
            until: None,
            at: None
        })
    );
    let until = shelf(r#"{"snoozedUntil":"2026-03-01T09:00:00.000Z"}"#);
    assert_eq!(
        until.snooze.and_then(|s| s.until),
        parse_millis("2026-03-01T09:00:00.000Z")
    );
    assert_eq!(shelf("{}"), ochre_core::Shelf::default());
}

#[test]
fn handoff_rows_come_across_and_a_thread_without_a_session_gets_imported_context() {
    let (_dir, conn) = fixture_db();
    conn.execute(
        "INSERT INTO projection_projects VALUES ('p1', 'Alpha', 'C:/work/alpha', NULL, '[]', ?, ?, NULL)",
        [ts("2026-01-01"), ts("2026-01-01")],
    )
    .expect("insert project");
    for (id, session) in [("t1", Some("claude-session-1")), ("t2", None)] {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_threads
             (thread_id, project_id, title, default_provider, runtime_mode, interaction_mode, created_at, updated_at, archived_at, deleted_at, payload_json)
             VALUES (?1, 'p1', ?1, 'claudeAgent', 'full-access', 'default', ?2, ?2, NULL, NULL, '{}')",
            rusqlite::params![id, ts("2026-02-01")],
        )
        .expect("insert thread");
        if let Some(session) = session {
            conn.execute(
                "INSERT INTO orchestration_v2_projection_provider_threads
                 (provider_thread_id, thread_id, provider, provider_session_id, status, first_run_ordinal, last_run_ordinal, updated_at, payload_json)
                 VALUES ('pt1', ?1, 'claudeAgent', NULL, 'active', 1, 1, ?2, ?3)",
                rusqlite::params![
                    id,
                    ts("2026-02-02"),
                    format!(r#"{{"nativeThreadRef": {{"nativeId": "{session}"}}}}"#)
                ],
            )
            .expect("insert provider thread");
        }
        conn.execute(
            "INSERT INTO orchestration_v2_projection_runs
             (run_id, thread_id, ordinal, provider, status, requested_at, completed_at, payload_json)
             VALUES ('r-' || ?1, ?1, 1, 'claudeAgent', 'completed', ?2, ?2, '{}')",
            rusqlite::params![id, ts("2026-02-04")],
        )
        .expect("insert run");
    }
    let insert_item = |id: &str, thread: &str, ordinal: i64, kind: &str, payload: &str| {
        conn.execute(
            "INSERT INTO orchestration_v2_projection_turn_items
             (turn_item_id, thread_id, run_id, ordinal, type, status, updated_at, payload_json)
             VALUES (?1, ?2, 'r-' || ?2, ?3, ?4, 'completed', ?5, ?6)",
            rusqlite::params![id, thread, ordinal, kind, ts("2026-02-04"), payload],
        )
        .expect("insert item");
    };
    for thread in ["t1", "t2"] {
        insert_item(
            &format!("{thread}-u"),
            thread,
            1,
            "user_message",
            r#"{"text": "hello"}"#,
        );
    }
    insert_item(
        "h1",
        "t1",
        2,
        "handoff",
        r#"{"title": "Provider handoff", "strategy": "delta_since_target_last_seen",
            "fromProviderInstanceIds": ["opencode"], "toProviderInstanceId": "claudeAgent",
            "fromModelSelections": [{"instanceId": "opencode", "model": "big-pickle"}],
            "toModel": "claude-sonnet-4-5", "startedAt": "2026-02-04T12:00:00.000Z"}"#,
    );
    // A merge-back summary has no Ochre counterpart.
    insert_item(
        "h2",
        "t1",
        3,
        "handoff",
        r#"{"strategy": "fork_delta_summary", "fromProviderInstanceIds": [],
            "toProviderInstanceId": "claudeAgent"}"#,
    );

    let plan = crate::import_from(&conn).expect("import");
    let (with_session, without) = (&plan.threads[0], &plan.threads[1]);
    assert_eq!(
        with_session.pending_context, None,
        "its provider conversation resumes"
    );
    assert_eq!(
        without.pending_context,
        Some(ochre_core::PendingContext::Imported)
    );
    let handoffs: Vec<_> = plan
        .items
        .iter()
        .filter_map(|i| match &i.kind {
            ItemKind::Handoff { handoff } => Some(handoff),
            _ => None,
        })
        .collect();
    assert_eq!(handoffs.len(), 1);
    let h = handoffs[0];
    assert_eq!(h.title, "Provider handoff");
    assert_eq!(
        h.strategy,
        ochre_core::handoff::HandoffStrategy::DeltaSinceTargetLastSeen
    );
    assert_eq!(h.from.provider, ProviderKind::OpenCode);
    assert_eq!(h.from.model.as_deref(), Some("big-pickle"));
    assert_eq!(h.to.provider, ProviderKind::ClaudeCode);
    assert!(h.delivery.is_some(), "it went to T3's session, not Ochre's");
    assert_eq!(plan.stats.skipped["item:type-handoff"], 1);
}

#[test]
fn a_tools_structured_input_and_output_come_over() {
    let input = json!({ "path": "src/lib.rs" });
    assert_eq!(crate::payload_str(&input), input);
    let out = |output: Value| crate::payload_output(&json!({ "output": output }));
    assert_eq!(out(json!("ok")).as_deref(), Some("ok"));
    assert_eq!(out(Value::Null), None);
    let blocks = json!([{ "type": "text", "text": "a" }, { "type": "text", "text": "b" }]);
    assert_eq!(out(blocks.clone()).as_deref(), Some("a\nb"));
    assert_eq!(out(json!({ "content": blocks })).as_deref(), Some("a\nb"));
    assert_eq!(out(json!({ "n": 1 })).as_deref(), Some("{\n  \"n\": 1\n}"));
}
