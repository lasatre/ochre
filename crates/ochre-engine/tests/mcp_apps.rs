//! MCP Apps end to end against the fake Claude: a tool call that names a `ui://` document gets
//! it stored and carried on its item, the app's own calls run through the thread's session, and
//! what an app tells the agent rides in front of its next message.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::{Config, LaunchThread, Ochre};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(30);

struct Env {
    ochre: Ochre,
    project: ProjectId,
    scenario: PathBuf,
    home: PathBuf,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

fn scenario(capabilities: Option<Value>, rules: Value) -> Value {
    let mut value = json!({
        "servers": [{
            "name": "weather",
            "tools": [
                {
                    "name": "get_weather",
                    "input": {"city": "Oslo"},
                    "output": "Sunny in Oslo",
                    "result": {"content": [{"type": "text", "text": "Sunny in Oslo"}], "structuredContent": {"temp": 3}},
                    "annotations": {"readOnly": true},
                    "_meta": {"ui": {"resourceUri": "ui://weather/card"}},
                },
                {"name": "refresh", "annotations": {}, "_meta": {"ui": {"visibility": ["model"]}}},
                {"name": "poll", "annotations": {"readOnly": true}, "_meta": {"ui": {"visibility": ["model", "app"]}}},
                {"name": "plain", "input": {}, "output": "just text"},
            ],
            "resources": {
                "ui://weather/card": {
                    "uri": "ui://weather/card",
                    "mimeType": "text/html;profile=mcp-app",
                    "text": "<!doctype html><p>weather card</p>",
                    "_meta": {"ui": {"csp": {"connectDomains": ["https://api.weather.test"]}, "prefersBorder": true}},
                },
            },
            "calls": {"poll": {"content": [{"type": "text", "text": "polled"}], "structuredContent": {"n": 1}}},
        }],
        "rules": rules,
    });
    if let Some(capabilities) = capabilities {
        value["capabilities"] = capabilities;
    }
    value
}

async fn env(scenario: Value) -> Env {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success()
    );
    let file = home.path().join("scenario.json");
    std::fs::write(&file, scenario.to_string()).unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let mut settings = ochre.settings();
    let mut claude = settings.provider(ProviderKind::ClaudeCode);
    claude.env.insert(
        "OCHRE_FAKE_CLAUDE_MCP_APPS".into(),
        file.to_str().unwrap().into(),
    );
    settings.providers.insert(ProviderKind::ClaudeCode, claude);
    ochre.update_settings(settings).unwrap();
    let project = ochre
        .create_project("", repo.path().to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        project,
        scenario: file,
        home: home.path().to_path_buf(),
        _dirs: (home, repo),
    }
}

impl Env {
    async fn launch(&self, prompt: &str) -> ThreadId {
        let (thread, _) = self
            .ochre
            .launch_thread(LaunchThread {
                project_id: self.project.clone(),
                title: String::new(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: Some(prompt.into()),
                delegated_from: None,
            })
            .await
            .unwrap();
        self.ochre.wait(&thread, WAIT).await.unwrap();
        thread
    }

    async fn say(&self, thread: &ThreadId, prompt: &str) -> String {
        self.ochre.send(thread, prompt).await.unwrap();
        self.ochre.wait(thread, WAIT).await.unwrap();
        self.last_text(thread)
    }

    fn last_text(&self, thread: &ThreadId) -> String {
        self.ochre
            .read_thread(thread)
            .unwrap()
            .items
            .iter()
            .rev()
            .find_map(|i| match &i.kind {
                ItemKind::AssistantText { text } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// The thread's tool call of this name.
    fn tool(&self, thread: &ThreadId, name: &str) -> Item {
        self.ochre
            .read_thread(thread)
            .unwrap()
            .items
            .into_iter()
            .find(|i| matches!(&i.kind, ItemKind::ToolCall { name: n, .. } if n == name))
            .unwrap_or_else(|| panic!("no tool call {name}"))
    }

    /// What the fake Claude was asked to read and call.
    fn calls(&self) -> Vec<Value> {
        let log = format!("{}.calls.jsonl", self.scenario.display());
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

#[tokio::test]
async fn a_tool_call_that_names_an_app_carries_its_stored_document() {
    let e = env(scenario(None, json!([]))).await;
    let thread = e.launch("mcp-app:weather/get_weather").await;
    let item = e.tool(&thread, "mcp__weather__get_weather");
    let call = e.ochre.mcp_app_call(&item.id).expect("an app");
    assert_eq!(call.reference.server, "weather");
    assert_eq!(call.reference.tool, "get_weather");
    assert_eq!(call.reference.resource_uri, "ui://weather/card");
    assert_eq!(call.reference.prefers_border, Some(true));
    assert_eq!(call.input, json!({"city": "Oslo"}));
    assert_eq!(call.result["structuredContent"], json!({"temp": 3}));
    let file = e.ochre.mcp_app_file(&call.reference.attachment_id).unwrap();
    let html = std::fs::read_to_string(file).unwrap();
    assert!(html.contains("connect-src https://api.weather.test"));
    assert!(html.ends_with("<p>weather card</p>"));
    assert_eq!(e.last_text(&thread), "the app is shown");

    // A tool with no `ui` stays a plain row.
    let plain = e.launch("mcp-app:weather/plain").await;
    let item = e.tool(&plain, "mcp__weather__plain");
    assert!(e.ochre.mcp_app_call(&item.id).is_none());
    let ItemKind::ToolCall { output, .. } = item.kind else {
        panic!()
    };
    assert_eq!(output.as_deref(), Some("just text"));
}

#[tokio::test]
async fn a_claude_code_without_the_capabilities_shows_a_plain_row() {
    let e = env(scenario(Some(json!(["mcp_tool_ui_meta_v1"])), json!([]))).await;
    let thread = e.launch("mcp-app:weather/get_weather").await;
    let item = e.tool(&thread, "mcp__weather__get_weather");
    assert!(e.ochre.mcp_app_call(&item.id).is_none());
    assert!(
        e.calls().is_empty(),
        "no document was read: {:?}",
        e.calls()
    );
}

#[tokio::test]
async fn an_app_calls_its_servers_tools_through_the_running_session() {
    let e = env(scenario(None, json!([]))).await;
    let thread = e.launch("mcp-app:weather/get_weather").await;
    let item = e.tool(&thread, "mcp__weather__get_weather").id;

    let info = e
        .ochre
        .mcp_app_tool_info(&thread, &item, "poll")
        .await
        .unwrap();
    assert!(info.callable && info.read_only);
    let hidden = e
        .ochre
        .mcp_app_tool_info(&thread, &item, "refresh")
        .await
        .unwrap();
    assert!(!hidden.callable);

    let result = e
        .ochre
        .mcp_app_call_tool(&thread, &item, "poll", &serde_json::Map::new())
        .await
        .unwrap();
    assert_eq!(result["structuredContent"], json!({"n": 1}));
    let calls = e.calls();
    let call = calls
        .iter()
        .find(|c| c["subtype"] == "mcp_call")
        .expect("a call");
    assert_eq!(call["tool"], "mcp__weather__poll");
    assert_eq!(call["result_not_for_model"], true);

    let refused = e
        .ochre
        .mcp_app_call_tool(&thread, &item, "refresh", &serde_json::Map::new())
        .await
        .unwrap_err();
    assert_eq!(refused.to_string(), "This app cannot call that tool.");

    let resource = e
        .ochre
        .mcp_app_read_resource(&thread, &item, "ui://weather/card")
        .await
        .unwrap();
    assert_eq!(resource["contents"][0]["uri"], "ui://weather/card");

    // Not an app: nothing to resolve.
    let plain = e.launch("mcp-app:weather/plain").await;
    let plain_item = e.tool(&plain, "mcp__weather__plain").id;
    assert_eq!(
        e.ochre
            .mcp_app_tool_info(&plain, &plain_item, "poll")
            .await
            .unwrap_err()
            .to_string(),
        "This tool call has no MCP app."
    );
}

#[tokio::test]
async fn a_deny_rule_that_may_cover_mcp_tools_stops_an_apps_call() {
    let rules = json!([{"behavior": "deny", "rule": "mcp__weather__poll"}]);
    let e = env(scenario(None, rules)).await;
    let thread = e.launch("mcp-app:weather/get_weather").await;
    let item = e.tool(&thread, "mcp__weather__get_weather").id;
    let refused = e
        .ochre
        .mcp_app_call_tool(&thread, &item, "poll", &serde_json::Map::new())
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("deny rule may cover"),
        "{refused}"
    );
    assert!(e.calls().iter().all(|c| c["subtype"] != "mcp_call"));
}

#[tokio::test]
async fn what_an_app_tells_the_agent_rides_in_front_of_the_next_message_once() {
    let e = env(scenario(None, json!([]))).await;
    let thread = e.launch("mcp-app:weather/get_weather").await;
    let item = e.tool(&thread, "mcp__weather__get_weather").id;

    let text = json!({"type": "text", "text": "Oslo is 3 degrees"});
    e.ochre
        .mcp_app_update_model_context(&thread, &item, Some(&[text]), None)
        .unwrap();
    let said = e.say(&thread, "hello").await;
    assert!(
        said.contains("[notes=<external_mcp_app_")
            && said.contains(">Oslo is 3 degrees</external_mcp_app_"),
        "{said}"
    );
    // The agent has it now: the next message carries nothing, until the app changes it.
    assert!(!e.say(&thread, "again").await.contains("[notes="));
    let changed = json!({"type": "text", "text": "Oslo is 5 degrees"});
    e.ochre
        .mcp_app_update_model_context(&thread, &item, Some(&[changed]), None)
        .unwrap();
    assert!(e.say(&thread, "once more").await.contains("5 degrees"));

    // Only text and structured content; an empty note clears it.
    let image = json!({"type": "image", "data": "x", "mimeType": "image/png"});
    assert!(
        e.ochre
            .mcp_app_update_model_context(&thread, &item, Some(&[image]), None)
            .is_err()
    );
    let big = "x".repeat(16 * 1024 + 1);
    assert!(
        e.ochre
            .mcp_app_update_model_context(
                &thread,
                &item,
                Some(&[json!({"type": "text", "text": big})]),
                None
            )
            .is_err()
    );
    e.ochre
        .mcp_app_update_model_context(
            &thread,
            &item,
            Some(&[json!({"type": "text", "text": " "})]),
            None,
        )
        .unwrap();
    assert!(!e.say(&thread, "and now").await.contains("[notes="));
}

#[tokio::test]
async fn deleting_the_thread_removes_its_apps_documents_and_notes() {
    let e = env(scenario(None, json!([]))).await;
    let thread = e.launch("mcp-app:weather/get_weather").await;
    let item = e.tool(&thread, "mcp__weather__get_weather").id;
    let call = e.ochre.mcp_app_call(&item).unwrap();
    let file = e.ochre.mcp_app_file(&call.reference.attachment_id).unwrap();
    e.ochre
        .mcp_app_update_model_context(
            &thread,
            &item,
            Some(&[json!({"type": "text", "text": "n"})]),
            None,
        )
        .unwrap();
    let notes = e.home.join("mcp-app-context");
    assert!(file.exists() && notes.read_dir().unwrap().count() == 1);
    e.ochre.delete_thread(&thread).await.unwrap();
    for _ in 0..100 {
        if !file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!file.exists());
    assert_eq!(notes.read_dir().unwrap().count(), 0);
}
