//! The agent surface of a provider switch: `thread_configure` changes the provider and
//! `thread_read` recovers the items a handoff left out.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::{Config, Ochre};
use ochre_mcp::tools::{ToolError, call};
use serde_json::json;

fn ok(result: Result<serde_json::Value, ToolError>) -> serde_json::Value {
    result.unwrap_or_else(|e| panic!("{}", e.0))
}

async fn open() -> (Ochre, ThreadId, tempfile::TempDir, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: None,
        opencode_binary: None,
        gh_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let project = ochre
        .create_project("", repo.path().to_str().unwrap())
        .await
        .unwrap();
    // A thread with one finished exchange, as the log stores it.
    let thread: Thread = serde_json::from_value(json!({
        "id": "thread-1", "project_id": project, "title": "t", "provider": "claude-code",
        "model": null, "permission_mode": "supervised", "provider_session_id": "sess",
        "archived": false, "created_at": 1, "updated_at": 1,
    }))
    .unwrap();
    let turn: Turn = serde_json::from_value(json!({
        "id": "turn-1", "thread_id": "thread-1", "status": { "state": "completed" },
        "created_at": 1, "started_at": 1, "ended_at": 2,
    }))
    .unwrap();
    let items: Vec<Item> = serde_json::from_value(json!([
        { "id": "item-1", "thread_id": "thread-1", "turn_id": "turn-1",
          "kind": { "type": "user-message", "text": "hello" }, "created_at": 1 },
        { "id": "item-2", "thread_id": "thread-1", "turn_id": "turn-1",
          "kind": { "type": "assistant-text", "text": "abcdefghij" }, "created_at": 2 },
    ]))
    .unwrap();
    ochre
        .dispatch(Command::ImportHistory {
            projects: ochre.list_projects(),
            threads: vec![thread],
            turns: vec![turn],
            items,
        })
        .await
        .unwrap();
    let id = ochre.read(|s| s.threads.keys().next().unwrap().clone());
    (ochre, id, home, repo)
}

#[tokio::test]
async fn an_omitted_item_is_read_in_pieces_by_id() {
    let (ochre, thread, _h, _r) = open().await;
    let id = ochre.read(|s| {
        s.items
            .values()
            .find(|i| matches!(i.kind, ItemKind::AssistantText { .. }))
            .unwrap()
            .id
            .clone()
    });
    let first = ok(call(
        &ochre,
        "thread_read",
        &json!({ "thread_id": thread, "item_id": id, "max_chars_per_item": 4 }),
    )
    .await);
    assert_eq!(first["item"]["kind"]["text"], "abcd");
    assert_eq!(first["next_text_offset"], 4);
    let rest = ok(call(
        &ochre,
        "thread_read",
        &json!({ "thread_id": thread, "item_id": id, "text_offset": 4, "max_chars_per_item": 20 }),
    )
    .await);
    assert_eq!(rest["item"]["kind"]["text"], "efghij");
    assert!(rest["next_text_offset"].is_null());
    let missing = call(
        &ochre,
        "thread_read",
        &json!({ "thread_id": thread, "item_id": "nope" }),
    )
    .await;
    assert!(missing.is_err());
}

#[tokio::test]
async fn thread_configure_switches_the_provider() {
    let (ochre, thread, _h, _r) = open().await;
    let out = ok(call(
        &ochre,
        "thread_configure",
        &json!({ "thread_id": thread, "provider": "open-code", "model": "big" }),
    )
    .await);
    assert_eq!(out["provider"], "open-code");
    assert_eq!(out["model"], "big");
    let t = ochre.read(|s| s.threads[&thread].clone());
    assert_eq!(t.provider, ProviderKind::OpenCode);
    assert_eq!(t.parked_sessions[0].session_id.as_deref(), Some("sess"));
    // Back to the same provider is a no-op for the session; its parked one comes forward.
    let back = ok(call(
        &ochre,
        "thread_configure",
        &json!({ "thread_id": thread, "provider": "claude-code" }),
    )
    .await);
    assert_eq!(back["provider"], "claude-code");
    let t = ochre.read(|s| s.threads[&thread].clone());
    assert_eq!(t.provider_session_id.as_deref(), Some("sess"));
    // An unavailable target is refused with T3's words.
    let refused = call(
        &ochre,
        "thread_configure",
        &json!({ "thread_id": thread, "provider": "codex" }),
    )
    .await
    .expect_err("refused");
    assert!(
        refused
            .0
            .contains("The target provider instance is unavailable."),
        "{}",
        refused.0
    );
}
