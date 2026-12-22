//! What a thread's effort, Fast mode, model and permission mode make Claude Code run with, at the
//! start and while it lives.

use super::*;
use serde_json::Value;

fn efforts(log: &std::path::Path) -> Vec<Option<String>> {
    logged(log)
        .iter()
        .map(|a| value_of(a, "--effort"))
        .collect()
}

fn lines(log: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

impl Env {
    /// A file the fake logs to from here on, when `variable` names it.
    fn log_to(&self, variable: &str) -> PathBuf {
        let log = self.dirs.0.path().join(format!("{variable}.jsonl"));
        let value = log.to_string_lossy().into_owned();
        self.claude(|c| {
            c.env.insert(variable.into(), value);
        });
        log
    }
}

/// The picker shows the catalog's default effort for a thread nobody chose one for.
#[tokio::test]
async fn claude_is_told_the_effort_the_picker_shows_however_a_thread_starts() {
    use ochre_engine::scheduled_tasks::{Schedule, TaskInput, ThreadMode};
    let e = env().await;
    let log = e.log_args();
    let shown = e.ochre.models(ProviderKind::ClaudeCode);
    let shown = shown.iter().find(|m| m.default).unwrap();
    let shown = shown.options.iter().find(|o| o.id == "effort").unwrap();
    let shown = &shown.choices.iter().find(|c| c.is_default).unwrap().id;
    assert_eq!(shown, "medium");

    let thread = e.launch("hello").await;
    e.send(&thread, "die").await;
    e.send(&thread, "again").await;
    let task = ochre_engine::delegation::DelegateTask {
        task: "look around".into(),
        ..Default::default()
    };
    let child = e.ochre.delegate_task(&thread, task).await.unwrap();
    e.idle(&child.child_thread_id).await;
    let side = e.ochre.start_side_chat(&thread, None, None).await.unwrap();
    e.send(&side, "a question").await;
    let task = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some("check".into()),
            schedule: Some(Schedule::Interval {
                every_ms: 3_600_000,
            }),
            project_id: Some(e.project.clone()),
            thread_mode: Some(ThreadMode::NewThread),
            ..Default::default()
        })
        .unwrap();
    let run = e.ochre.run_scheduled_task_now(&task.id).await.unwrap();
    e.idle(&run.unwrap()).await;
    assert_eq!(efforts(&log), vec![Some("medium".to_owned()); 5]);
    // The model and options stay as nobody's choice: only what runs is told.
    assert!(e.thread(&thread).model_options.is_empty());
}

/// The picker names no effort for a conversation whose model nobody knows, so none is passed
/// until Claude Code says which model it is and the picker shows both.
#[tokio::test]
async fn an_older_conversation_keeps_its_effort_until_the_picker_shows_one() {
    let e = env().await;
    let log = e.log_args();
    e.claude(|c| {
        c.env
            .insert("ANTHROPIC_MODEL".into(), "my-gateway/model".into());
    });
    let thread = e.launch("hello").await;
    e.claude(|c| {
        c.env.remove("ANTHROPIC_MODEL");
    });
    e.send(&thread, "die").await;
    e.ochre.disconnect_session(&thread).await.unwrap();
    e.send(&thread, "again").await;
    assert_eq!(efforts(&log), [None, None]);
    assert_eq!(
        e.thread(&thread).model.as_deref(),
        Some("claude-sonnet-5-5")
    );
    e.send(&thread, "die").await;
    e.send(&thread, "again").await;
    assert_eq!(
        efforts(&log).pop().unwrap().as_deref(),
        Some("high"),
        "that model's default"
    );
}

/// Titles and the like run what the catalog says too.
#[tokio::test]
async fn generated_text_runs_at_the_models_default_effort() {
    let e = env().await;
    let log = e.log_to("OCHRE_FAKE_CLAUDE_ONESHOTS");
    e.launch("hello").await;
    let run = e.until_logged(&log, 1).await.remove(0);
    let args: Vec<String> = serde_json::from_value(run["args"].clone()).unwrap();
    assert_eq!(value_of(&args, "--model").as_deref(), Some("haiku"));
    assert_eq!(value_of(&args, "--effort").as_deref(), Some("medium"));
}

/// Titles run without the user's hooks, tools, MCP servers or the project's instructions.
#[tokio::test]
async fn generated_text_skips_hooks_and_what_it_does_not_need() {
    let e = env().await;
    let log = e.log_to("OCHRE_FAKE_CLAUDE_ONESHOTS");
    e.claude(|c| {
        c.args = vec!["--settings".into(), r#"{"apiKeyHelper":"key"}"#.into()];
    });
    e.launch("hello").await;
    let run = e.until_logged(&log, 1).await.remove(0);
    let args: Vec<String> = serde_json::from_value(run["args"].clone()).unwrap();
    let settings: Value = serde_json::from_str(&value_of(&args, "--settings").unwrap()).unwrap();
    assert_eq!(settings["disableAllHooks"], true);
    assert_eq!(settings["apiKeyHelper"], "key");
    assert_eq!(value_of(&args, "--tools").as_deref(), Some(""));
    assert_eq!(
        value_of(&args, "--permission-mode").as_deref(),
        Some("dontAsk")
    );
    for flag in ["--strict-mcp-config", "--disable-slash-commands"] {
        assert!(args.iter().any(|a| a == flag), "{flag}");
    }
    let cwd = PathBuf::from(run["cwd"].as_str().unwrap());
    assert_eq!(cwd.file_name().unwrap(), "claude-title");
}

impl Env {
    async fn until_logged(&self, log: &std::path::Path, n: usize) -> Vec<Value> {
        self.until("enough lines in the log", |_| {
            let found = lines(log);
            (found.len() >= n).then_some(found)
        })
        .await
    }
}

/// A resumed conversation waits for its MCP servers, whoever starts the process; the user's own
/// value stays.
#[tokio::test]
async fn a_resumed_conversation_waits_for_its_mcp_servers() {
    let e = env().await;
    let log = e.log_to("OCHRE_FAKE_CLAUDE_ENV_LOG");
    let args = e.log_args();
    let thread = e.launch("hello").await;
    // The session's own restart, then a new session.
    e.send(&thread, "die").await;
    e.send(&thread, "again").await;
    e.ochre.disconnect_session(&thread).await.unwrap();
    e.send(&thread, "again").await;
    e.claude(|c| {
        c.env
            .insert("MCP_CONNECTION_NONBLOCKING".into(), "1".into());
    });
    e.ochre.disconnect_session(&thread).await.unwrap();
    e.send(&thread, "again").await;
    let resumed: Vec<bool> = logged(&args)
        .iter()
        .map(|a| value_of(a, "--resume").is_some())
        .collect();
    assert_eq!(resumed, [false, true, true, true]);
    let waits: Vec<Option<String>> = lines(&log)
        .iter()
        .map(|env| {
            env["MCP_CONNECTION_NONBLOCKING"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    // The first one's is what this process was started with, if anything.
    let resumed: Vec<_> = waits[1..].iter().map(Option::as_deref).collect();
    assert_eq!(resumed, [Some("0"), Some("0"), Some("1")]);
}
