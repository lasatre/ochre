//! MCP Apps end to end against the fake Claude: a tool call that names a `ui://` document gets
//! it stored and carried on its item, the app's own calls run through the thread's session, and
//! what an app tells the agent rides in front of its next message.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::{Config, LaunchThread, Ochre};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

struct Env {
    ochre: Ochre,
    project: ProjectId,
    scenario: PathBuf,
    home: PathBuf,
    _dirs: (ochre_testdir::TempDir, ochre_testdir::TempDir),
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
                {"name": "write_it", "annotations": {}},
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
            "calls": {
                "poll": {"content": [{"type": "text", "text": "polled"}], "structuredContent": {"n": 1}},
                "write_it": {"content": [{"type": "text", "text": "written"}]},
            },
        }],
        "rules": rules,
    });
    if let Some(capabilities) = capabilities {
        value["capabilities"] = capabilities;
    }
    value
}

async fn env(scenario: Value) -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = ochre_testdir::tempdir().unwrap();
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
        glab_binary: None,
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
        self.idle(&thread).await;
        thread
    }

    async fn say(&self, thread: &ThreadId, prompt: &str) -> String {
        self.ochre.send(thread, prompt).await.unwrap();
        self.idle(thread).await;
        self.last_text(thread)
    }

    async fn idle(&self, thread: &ThreadId) {
        let activity = self.ochre.wait(thread, WAIT).await.unwrap();
        assert_ne!(activity, ThreadActivity::Running, "the turn never ended");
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

    /// The thread's weather call once its app has joined the row, which may be after the turn.
    async fn app(&self, thread: &ThreadId) -> Item {
        let mut updates = self.ochre.subscribe();
        let app = tokio::time::timeout(WAIT, async {
            loop {
                let item = self.tool(thread, "mcp__weather__get_weather");
                if self.ochre.mcp_app_call(&item.id).is_some() {
                    return item;
                }
                let _ = updates.recv().await;
            }
        });
        app.await.expect("the call has an app")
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
    let item = e.app(&thread).await;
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
    let item = e.app(&thread).await.id;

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
    let item = e.app(&thread).await.id;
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
    let item = e.app(&thread).await.id;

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
    let item = e.app(&thread).await.id;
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

// ---- the host protocol in a page ----------------------------------------------------------------

use ochre_engine::automation::{BoxFut, CdpEvent, PageLink};
use ochre_engine::html_render::capture::Capturer;
use ochre_engine::html_render::theme::default_theme;
use ochre_engine::mcp_app::driver::{
    AppRun, Command, Facts, Frame, Interaction, arguments_of, drive,
};
use ochre_engine::mcp_app::host::DisplayMode;
use tokio::sync::broadcast;

/// A page that records what the host posts into it and raises what the app would post.
struct FakePage {
    events: broadcast::Sender<CdpEvent>,
    posted: Mutex<Vec<Value>>,
    news: tokio::sync::Notify,
}

impl FakePage {
    fn app_posts(&self, message: Value) {
        let _ = self.events.send(CdpEvent {
            method: "Runtime.bindingCalled".into(),
            params: json!({"name": "ochreIpc", "payload": message.to_string()}),
        });
    }

    async fn posted_where(&self, matches: impl Fn(&Value) -> bool) -> Value {
        let found = tokio::time::timeout(WAIT, async {
            loop {
                let found = self
                    .posted
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|m| matches(m))
                    .cloned();
                match found {
                    Some(found) => return found,
                    None => self.news.notified().await,
                }
            }
        });
        if let Ok(found) = found.await {
            return found;
        }
        panic!(
            "nothing matching was posted: {:?}",
            self.posted.lock().unwrap()
        );
    }

    async fn answer_to(&self, id: &str) -> Value {
        self.posted_where(|m| m["id"] == id).await
    }
}

impl PageLink for FakePage {
    fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>> {
        if method == "Runtime.evaluate"
            && let Some(expression) = params["expression"].as_str()
            && let Some(start) = expression.find("__ochreDeliver(")
        {
            let json = &expression[start + "__ochreDeliver(".len()..expression.len() - 1];
            self.posted
                .lock()
                .unwrap()
                .push(serde_json::from_str(json).unwrap());
            self.news.notify_one();
        }
        let answer = match method {
            "Page.getFrameTree" => json!({"frameTree": {"frame": {"id": "main"}}}),
            "Page.addScriptToEvaluateOnNewDocument" => json!({"identifier": "shim"}),
            _ => json!({}),
        };
        Box::pin(async move { Ok(answer) })
    }

    fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }
}

/// What the person at the window says, and what the host was asked to do.
#[derive(Default)]
struct Person {
    say_yes: Mutex<Option<bool>>,
    log: Mutex<Vec<String>>,
}

impl Interaction for Person {
    fn confirm_tool(&self, server: &str, tool: &str, arguments: &str) -> BoxFut<'_, Option<bool>> {
        self.log.lock().unwrap().push(format!(
            "confirm tool {server} {tool} {}",
            arguments.replace('\n', "")
        ));
        let answer = *self.say_yes.lock().unwrap();
        Box::pin(async move { answer })
    }
    fn confirm_message(&self, server: &str, text: &str) -> BoxFut<'_, Option<bool>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("confirm message {server} {text}"));
        let answer = *self.say_yes.lock().unwrap();
        Box::pin(async move { answer })
    }
    fn confirm_save(&self, _: &str, names: &str) -> BoxFut<'_, Option<bool>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("confirm save {names}"));
        let answer = *self.say_yes.lock().unwrap();
        Box::pin(async move { answer })
    }
    fn open_link(&self, url: &str) -> BoxFut<'_, Result<(), String>> {
        self.log.lock().unwrap().push(format!("link {url}"));
        Box::pin(async { Ok(()) })
    }
    fn send_message(&self, text: &str) -> BoxFut<'_, Result<(), String>> {
        self.log.lock().unwrap().push(format!("message {text}"));
        Box::pin(async { Ok(()) })
    }
    fn request_display_mode(&self, mode: DisplayMode) -> BoxFut<'_, DisplayMode> {
        self.log
            .lock()
            .unwrap()
            .push(format!("mode {}", mode.as_str()));
        Box::pin(async move { mode })
    }
    fn save_file(&self, name: &str, mime: &str, bytes: Vec<u8>) -> BoxFut<'_, Result<(), String>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("save {name} {mime} {}", bytes.len()));
        Box::pin(async { Ok(()) })
    }
    fn ready(&self) {
        self.log.lock().unwrap().push("ready".into());
    }
    fn size_changed(&self, _: Option<f64>, height: Option<f64>) {
        self.log.lock().unwrap().push(format!("size {height:?}"));
    }
    fn request_teardown(&self) {
        self.log.lock().unwrap().push("teardown requested".into());
    }
}

fn rpc(id: &str, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

#[tokio::test]
async fn an_app_in_a_page_gets_its_host_and_its_calls_run_through_the_session() {
    let e = env(scenario(None, json!([]))).await;
    let thread = e.launch("mcp-app:weather/get_weather").await;
    let item = e.app(&thread).await.id;
    let call = e.ochre.mcp_app_call(&item).unwrap();

    let page = Arc::new(FakePage {
        events: broadcast::channel(64).0,
        posted: Mutex::default(),
        news: Default::default(),
    });
    let capturer = Arc::new(Capturer::open(page.clone()).await.unwrap());
    let messages = capturer.install_app_bridge().await.unwrap();
    let (commands_tx, commands) = tokio::sync::mpsc::unbounded_channel();
    let person = Arc::new(Person::default());
    let frame = Frame {
        theme: default_theme(true),
        mode: DisplayMode::Inline,
        width: 640.0,
        height: None,
    };
    let driver = tokio::spawn(drive(
        capturer.clone(),
        messages,
        commands,
        AppRun {
            backend: std::sync::Arc::new(e.ochre.clone()),
            thread: thread.clone(),
            item: item.clone(),
            reference: call.reference.clone(),
            arguments: arguments_of(&call.input),
            result: call.result.clone(),
        },
        person.clone(),
        Facts::default(),
        frame.clone(),
    ));

    // initialize, then initialized: the app gets its call.
    page.app_posts(rpc(
        "init",
        "ui/initialize",
        json!({"appCapabilities": {"availableDisplayModes": ["inline", "fullscreen"]}}),
    ));
    let init = page.answer_to("init").await;
    assert_eq!(
        init["result"]["hostCapabilities"]["sandbox"]["csp"],
        json!({"connectDomains": ["https://api.weather.test"]})
    );
    page.app_posts(json!({"jsonrpc": "2.0", "method": "ui/notifications/initialized"}));
    let input = page
        .posted_where(|m| m["method"] == "ui/notifications/tool-input")
        .await;
    assert_eq!(input["params"]["arguments"], json!({"city": "Oslo"}));
    let result = page
        .posted_where(|m| m["method"] == "ui/notifications/tool-result")
        .await;
    assert_eq!(result["params"]["structuredContent"], json!({"temp": 3}));
    page.app_posts(json!({"jsonrpc": "2.0", "method": "ui/notifications/size-changed", "params": {"height": 240}}));

    // A read-only tool runs without asking; the model never sees it.
    page.app_posts(rpc(
        "poll",
        "tools/call",
        json!({"name": "poll", "arguments": {}}),
    ));
    assert_eq!(
        page.answer_to("poll").await["result"]["structuredContent"],
        json!({"n": 1})
    );
    // One that may change things asks first, and a no leaves it unrun.
    *person.say_yes.lock().unwrap() = Some(false);
    page.app_posts(rpc(
        "no",
        "tools/call",
        json!({"name": "write_it", "arguments": {"a": 1}}),
    ));
    assert_eq!(
        page.answer_to("no").await["error"]["message"],
        "Declined by the user."
    );
    assert!(
        e.calls()
            .iter()
            .all(|c| c["tool"] != "mcp__weather__write_it")
    );
    *person.say_yes.lock().unwrap() = Some(true);
    page.app_posts(rpc(
        "yes",
        "tools/call",
        json!({"name": "write_it", "arguments": {"a": 1}}),
    ));
    assert_eq!(
        page.answer_to("yes").await["result"]["content"][0]["text"],
        "written"
    );
    // Hidden from apps, or when nobody can be asked, it does not run.
    page.app_posts(rpc("hidden", "tools/call", json!({"name": "refresh"})));
    assert_eq!(
        page.answer_to("hidden").await["error"]["message"],
        "This app cannot call that tool."
    );
    *person.say_yes.lock().unwrap() = None;
    page.app_posts(rpc("mute", "tools/call", json!({"name": "write_it"})));
    assert_eq!(
        page.answer_to("mute").await["error"]["message"],
        "Ochre could not ask for approval here."
    );
    *person.say_yes.lock().unwrap() = Some(true);

    // Messages, links, display mode, saving, and what it tells the agent.
    page.app_posts(rpc(
        "msg",
        "ui/message",
        json!({"role": "user", "content": {"type": "text", "text": "refresh please"}}),
    ));
    page.answer_to("msg").await;
    page.app_posts(rpc(
        "link",
        "ui/open-link",
        json!({"url": "https://example.com/a"}),
    ));
    page.answer_to("link").await;
    page.app_posts(rpc(
        "mode",
        "ui/request-display-mode",
        json!({"mode": "fullscreen"}),
    ));
    assert_eq!(
        page.answer_to("mode").await["result"],
        json!({"mode": "fullscreen"})
    );
    page.app_posts(rpc("save", "ui/download-file", json!({"contents": [{"type": "resource", "resource": {"uri": "file:///r.csv", "mimeType": "text/csv", "text": "a,b"}}]})));
    page.answer_to("save").await;
    page.app_posts(rpc(
        "ctx",
        "ui/update-model-context",
        json!({"content": [{"type": "text", "text": "Oslo, 3 degrees"}]}),
    ));
    page.answer_to("ctx").await;
    let log = person.log.lock().unwrap().clone();
    assert!(
        log.contains(&"ready".to_owned()) && log.contains(&"size Some(240.0)".to_owned()),
        "{log:?}"
    );
    assert!(log.contains(&"message refresh please".to_owned()));
    assert!(log.contains(&"link https://example.com/a".to_owned()));
    assert!(log.contains(&"mode fullscreen".to_owned()));
    assert!(log.contains(&"save r.csv text/csv 3".to_owned()));
    assert!(
        log.iter()
            .any(|l| l.starts_with("confirm tool weather write_it"))
    );
    assert!(log.contains(&"confirm message weather refresh please".to_owned()));
    assert!(e.say(&thread, "hello").await.contains("Oslo, 3 degrees"));

    // The window's theme changes reach the app; closing asks it to wrap up first.
    let light = Frame {
        theme: default_theme(false),
        ..frame
    };
    commands_tx.send(Command::Frame(light)).unwrap();
    let changed = page
        .posted_where(|m| m["method"] == "ui/notifications/host-context-changed")
        .await;
    assert_eq!(changed["params"]["theme"], "light");
    commands_tx.send(Command::Teardown).unwrap();
    let teardown = page
        .posted_where(|m| m["method"] == "ui/resource-teardown")
        .await;
    page.app_posts(json!({"jsonrpc": "2.0", "id": teardown["id"], "result": {}}));
    tokio::time::timeout(WAIT, driver).await.unwrap().unwrap();
}

// ---- the timeline's picture ---------------------------------------------------------------------

use ochre_engine::html_render::HtmlHost;
use ochre_engine::html_render::theme::Theme;

/// A page that loads, then plays the app: it initializes, takes its tool call and says how tall
/// it is.
struct PlayingPage {
    events: broadcast::Sender<CdpEvent>,
    sent: Mutex<Vec<(String, Value)>>,
    height: u32,
}

impl PageLink for PlayingPage {
    fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>> {
        self.sent
            .lock()
            .unwrap()
            .push((method.to_owned(), params.clone()));
        let events = self.events.clone();
        let height = self.height;
        let answer = match method {
            "Page.getFrameTree" => json!({"frameTree": {"frame": {"id": "main"}}}),
            "Page.addScriptToEvaluateOnNewDocument" => json!({"identifier": "shim"}),
            "Page.navigate" if params["url"] == "about:blank" => json!({"loaderId": "blank"}),
            "Page.navigate" => {
                let _ = events.send(CdpEvent {
                    method: "Page.lifecycleEvent".into(),
                    params: json!({"name": "load", "loaderId": "L1"}),
                });
                tokio::spawn(async move {
                    let post = |message: Value| {
                        let _ = events.send(CdpEvent {
                            method: "Runtime.bindingCalled".into(),
                            params: json!({"name": "ochreIpc", "payload": message.to_string()}),
                        });
                    };
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    post(rpc("init", "ui/initialize", json!({})));
                    post(json!({"jsonrpc": "2.0", "method": "ui/notifications/initialized"}));
                    post(
                        json!({"jsonrpc": "2.0", "method": "ui/notifications/size-changed", "params": {"height": height}}),
                    );
                });
                json!({"loaderId": "L1"})
            }
            "Runtime.evaluate"
                if params["expression"]
                    .as_str()
                    .is_some_and(|e| e.contains("navigator.language")) =>
            {
                json!({"result": {"value": "{\"locale\":\"en-US\",\"timeZone\":\"Europe/Oslo\"}"}})
            }
            "Page.captureScreenshot" => json!({"data": "UE5H"}),
            _ => json!({}),
        };
        Box::pin(async move { Ok(answer) })
    }

    fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }
}

struct Window {
    page: Arc<PlayingPage>,
    captures: Mutex<u32>,
}

impl HtmlHost for Window {
    fn capture_link(&self) -> BoxFut<'_, Result<Arc<dyn PageLink>, String>> {
        *self.captures.lock().unwrap() += 1;
        let page: Arc<dyn PageLink> = self.page.clone();
        Box::pin(async move { Ok(page) })
    }
    fn close_capture(&self) -> BoxFut<'_, ()> {
        Box::pin(async {})
    }
    fn theme(&self, dark: Option<bool>) -> BoxFut<'_, Theme> {
        let theme = default_theme(dark.unwrap_or(true));
        Box::pin(async move { theme })
    }
    fn take_proxy_notes(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

#[tokio::test]
async fn a_picture_of_an_app_is_taken_after_it_has_its_result_and_its_height() {
    let e = env(scenario(None, json!([]))).await;
    let thread = e.launch("mcp-app:weather/get_weather").await;
    let item = e.app(&thread).await.id;
    let window = Arc::new(Window {
        page: Arc::new(PlayingPage {
            events: broadcast::channel(64).0,
            sent: Mutex::default(),
            height: 240,
        }),
        captures: Mutex::default(),
    });
    e.ochre.set_html_host(Some(window.clone()));
    let theme = default_theme(false);
    let shot = e
        .ochre
        .mcp_app_snapshot(&thread, &item, 700.0, 1.5, &theme)
        .await
        .unwrap();
    assert_eq!(shot.content_height, 240);
    assert!(shot.path.to_string_lossy().ends_with(".h240.png"));
    assert_eq!(std::fs::read(&shot.path).unwrap(), base64_decode("UE5H"));
    {
        let sent = window.page.sent.lock().unwrap();
        let methods: Vec<&str> = sent.iter().map(|(m, _)| m.as_str()).collect();
        assert!(
            methods.contains(&"Runtime.addBinding") && methods.contains(&"Runtime.removeBinding")
        );
        let frame = sent
            .iter()
            .rev()
            .find(|(m, _)| m == "Emulation.setDeviceMetricsOverride")
            .unwrap();
        assert_eq!(
            (frame.1["width"].as_u64(), frame.1["height"].as_u64()),
            (Some(696), Some(240))
        );
        let shot_call = sent
            .iter()
            .find(|(m, _)| m == "Page.captureScreenshot")
            .unwrap();
        assert_eq!(shot_call.1["clip"]["height"], 240);
        let navigated: Vec<&str> = sent
            .iter()
            .filter(|(m, _)| m == "Page.navigate")
            .filter_map(|(_, p)| p["url"].as_str())
            .collect();
        assert!(
            navigated
                .iter()
                .any(|u| u.ends_with("#ochre-color-scheme=light")),
            "{navigated:?}"
        );
    }
    // The same picture is found again without a capture.
    let again = e
        .ochre
        .mcp_app_snapshot(&thread, &item, 700.0, 1.5, &theme)
        .await
        .unwrap();
    assert_eq!(again.path, shot.path);
    assert_eq!(*window.captures.lock().unwrap(), 1);
    // A thread whose tool call has no app has no picture.
    let plain = e.launch("mcp-app:weather/plain").await;
    let plain_item = e.tool(&plain, "mcp__weather__plain").id;
    assert!(
        e.ochre
            .mcp_app_snapshot(&plain, &plain_item, 700.0, 1.5, &theme)
            .await
            .is_err()
    );
}

fn base64_decode(text: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap()
}
