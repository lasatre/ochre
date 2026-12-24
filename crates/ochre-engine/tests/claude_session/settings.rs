//! What a thread's effort, Fast mode, model and permission mode make Claude Code run with, at the
//! start and while it lives.

use super::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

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

const OPUS: &str = "claude-opus-5-5";
const REFUSED: &str = "Stop the current turn to change the runtime mode.";
const KEEPS_WORK: &str = "The current session is still running background agents or commands, and this change would end them. Wait for them to finish, or press Stop, then try again.";

fn chosen(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

impl Env {
    async fn mode(&self, thread: &ThreadId, mode: PermissionMode) -> Result<(), String> {
        let t = self.thread(thread);
        self.ochre
            .set_thread_settings(thread, t.model, t.model_options, mode)
            .await
            .map_err(|e| e.to_string())
    }

    async fn pick(&self, thread: &ThreadId, model: &str, options: &[(&str, &str)]) {
        let mode = self.thread(thread).permission_mode;
        self.ochre
            .set_thread_settings(thread, Some(model.into()), chosen(options), mode)
            .await
            .unwrap();
    }

    /// Ends a `hang`.
    async fn finish(&self, thread: &ThreadId) {
        self.ochre.interrupt(thread).await.unwrap();
        self.idle(thread).await;
    }
}

/// The requests alone, and whether they came during a turn.
fn asked(log: &std::path::Path) -> Vec<(bool, Value)> {
    lines(log)
        .into_iter()
        .map(|l| (l["in_turn"] == true, l["request"].clone()))
        .collect()
}

fn set_mode(mode: &str) -> Value {
    json!({ "subtype": "set_permission_mode", "mode": mode })
}

fn flags(effort: &str, fast: Value) -> Value {
    json!({ "subtype": "apply_flag_settings",
        "settings": { "effortLevel": effort, "fastMode": fast, "ultracode": null } })
}

#[tokio::test]
async fn picking_what_is_already_picked_does_nothing() {
    let e = env().await;
    let (args, controls) = (e.log_args(), e.log_to("OCHRE_FAKE_CLAUDE_CONTROL_LOG"));
    let thread = e.start("hang", None).await;
    e.until_running(&thread).await;
    let before = e.thread(&thread);
    e.mode(&thread, PermissionMode::Supervised).await.unwrap();
    // The picker's "default" and the model it stands for.
    e.ochre
        .set_thread_settings(&thread, None, chosen(&[]), PermissionMode::Supervised)
        .await
        .unwrap();
    assert_eq!(e.thread(&thread), before);
    e.finish(&thread).await;
    e.send(&thread, "again").await;
    assert_eq!(logged(&args).len(), 1, "one process");
    assert_eq!(asked(&controls), []);
}

/// The turn goes on, the effort and Fast mode apply to it, another model waits for its end.
#[tokio::test]
async fn a_change_during_a_turn_leaves_the_turn_alone() {
    let e = env().await;
    let (args, controls) = (e.log_args(), e.log_to("OCHRE_FAKE_CLAUDE_CONTROL_LOG"));
    let thread = e.start("hang", Some(OPUS)).await;
    e.until_running(&thread).await;
    e.pick(&thread, OPUS, &[("effort", "low"), ("fastMode", "true")])
        .await;
    e.until_logged(&controls, 1).await;
    assert_eq!(asked(&controls), [(true, flags("low", json!(true)))]);

    e.pick(&thread, "claude-sonnet-5-6", &[("effort", "high")])
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(asked(&controls).len(), 1, "the model waits");
    assert_eq!(e.turns(&thread)[0].status, TurnStatus::Running);
    e.finish(&thread).await;
    assert_eq!(e.turns(&thread)[0].status, TurnStatus::Interrupted);
    e.send(&thread, "again").await;
    assert_eq!(
        asked(&controls)[1..],
        [
            (
                false,
                json!({ "subtype": "set_model", "model": "claude-sonnet-5-6" })
            ),
            (false, flags("high", Value::Null)),
        ]
    );
    // The model's own note about the switch is no turn.
    assert_eq!(e.turns(&thread).len(), 2);
    assert_eq!(logged(&args).len(), 1, "one process");
    // What a later process is started with.
    e.send(&thread, "die").await;
    e.send(&thread, "again").await;
    let last = logged(&args).pop().unwrap();
    assert_eq!(
        value_of(&last, "--model").as_deref(),
        Some("claude-sonnet-5-6")
    );
    assert_eq!(value_of(&last, "--effort").as_deref(), Some("high"));
}

#[tokio::test]
async fn the_permission_mode_is_refused_during_a_turn() {
    let e = env().await;
    let controls = e.log_to("OCHRE_FAKE_CLAUDE_CONTROL_LOG");
    let thread = e.start("hang", None).await;
    e.until_running(&thread).await;
    for mode in [PermissionMode::FullAccess, PermissionMode::Plan] {
        let refused = e.mode(&thread, mode).await.unwrap_err();
        assert!(refused.contains(REFUSED), "{refused}");
    }
    assert_eq!(
        e.thread(&thread).permission_mode,
        PermissionMode::Supervised
    );
    assert_eq!(e.turns(&thread)[0].status, TurnStatus::Running);
    assert_eq!(asked(&controls), []);
    e.finish(&thread).await;
}

/// Background work lives in the process, so an idle one is told instead of replaced.
#[tokio::test]
async fn an_idle_session_takes_a_change_without_losing_its_background_work() {
    let e = env().await;
    let (args, controls) = (e.log_args(), e.log_to("OCHRE_FAKE_CLAUDE_CONTROL_LOG"));
    let thread = e.launch("task:start").await;
    e.mode(&thread, PermissionMode::AcceptEdits).await.unwrap();
    assert_eq!(asked(&controls), [(false, set_mode("acceptEdits"))]);
    e.pick(&thread, "claude-sonnet-5-6", &[]).await;
    e.until_logged(&controls, 3).await;
    assert_eq!(e.turns(&thread).len(), 1);
    // Claude Code takes Full access only at its start.
    let refused = e
        .mode(&thread, PermissionMode::FullAccess)
        .await
        .unwrap_err();
    assert!(refused.contains(KEEPS_WORK), "{refused}");
    assert_eq!(
        e.thread(&thread).permission_mode,
        PermissionMode::AcceptEdits
    );
    e.send(&thread, "task:finish").await;
    assert_eq!(logged(&args).len(), 1, "one process");
    e.mode(&thread, PermissionMode::FullAccess).await.unwrap();
    e.send(&thread, "again").await;
    let last = logged(&args).pop().unwrap();
    assert_eq!(logged(&args).len(), 2);
    assert_eq!(
        value_of(&last, "--permission-mode").as_deref(),
        Some("bypassPermissions")
    );
    assert!(value_of(&last, "--resume").is_some());
    // And out of it again without a new process.
    e.mode(&thread, PermissionMode::Supervised).await.unwrap();
    e.send(&thread, "again").await;
    assert_eq!(asked(&controls).pop().unwrap().1, set_mode("default"));
    assert_eq!(logged(&args).len(), 2);
}

/// Nobody may believe a stricter mode holds while Claude Code still runs in the old one.
#[tokio::test]
async fn a_stricter_mode_shows_only_once_claude_code_took_it() {
    let e = env().await;
    let controls = e.log_to("OCHRE_FAKE_CLAUDE_CONTROL_LOG");
    e.claude(|c| {
        c.env
            .insert("OCHRE_FAKE_CLAUDE_CONTROL_DELAY".into(), "700".into());
    });
    let thread = e.launch("hello").await;
    e.mode(&thread, PermissionMode::AcceptEdits).await.unwrap();
    let change = e.mode(&thread, PermissionMode::Supervised);
    let watch = async {
        e.until_logged(&controls, 2).await;
        e.thread(&thread).permission_mode
    };
    let (changed, meanwhile) = tokio::join!(change, watch);
    changed.unwrap();
    assert_eq!(meanwhile, PermissionMode::AcceptEdits);
    assert_eq!(
        e.thread(&thread).permission_mode,
        PermissionMode::Supervised
    );
}

/// A message sent while the mode changes runs in the mode the thread shows.
#[tokio::test]
async fn a_message_that_beats_a_permission_change_keeps_the_mode_shown() {
    let e = env().await;
    let controls = e.log_to("OCHRE_FAKE_CLAUDE_CONTROL_LOG");
    e.claude(|c| {
        c.env
            .insert("OCHRE_FAKE_CLAUDE_CONTROL_DELAY".into(), "700".into());
    });
    let thread = e.launch("hello").await;
    let change = e.mode(&thread, PermissionMode::AcceptEdits);
    let message = async {
        e.until_logged(&controls, 1).await;
        e.ochre.send(&thread, "hang").await.unwrap();
    };
    let (changed, ()) = tokio::join!(change, message);
    assert!(changed.unwrap_err().contains(REFUSED));
    e.until_running(&thread).await;
    let shown = e.thread(&thread).permission_mode;
    assert_eq!(shown, PermissionMode::Supervised);
    e.until_logged(&controls, 2).await;
    assert_eq!(
        asked(&controls),
        [
            (false, set_mode("acceptEdits")),
            (false, set_mode("default"))
        ]
    );
    e.finish(&thread).await;
}

/// Claude Code can refuse a model; a new process then settles it, unless work would be lost.
#[tokio::test]
async fn a_change_claude_code_refuses_takes_a_new_process() {
    let e = env().await;
    let args = e.log_args();
    e.claude(|c| {
        c.env
            .insert("OCHRE_FAKE_CLAUDE_REFUSE".into(), "set_model".into());
    });
    let thread = e.launch("task:start").await;
    e.pick(&thread, "claude-sonnet-5-6", &[]).await;
    e.send(&thread, "again").await;
    let TurnStatus::Failed { message } = e.turns(&thread).pop().unwrap().status else {
        panic!("{:?}", e.turns(&thread));
    };
    assert!(message.starts_with("Claude has background or scheduled work"));
    assert_eq!(logged(&args).len(), 1, "the work goes on");

    let thread = e.launch("hello").await;
    e.pick(&thread, "claude-sonnet-5-6", &[]).await;
    e.send(&thread, "again").await;
    assert_eq!(e.last_text(&thread), "echo: again [resume-at=none]");
    let last = logged(&args).pop().unwrap();
    assert_eq!(
        value_of(&last, "--model").as_deref(),
        Some("claude-sonnet-5-6")
    );
    assert!(value_of(&last, "--resume").is_some());
}

/// The start of a request is what the prompt cache is keyed on: the tools, the system prompt and
/// the arguments that choose them. If this test fails, every restart of a session makes the whole
/// conversation be read again at full price. Put what changes into the turn's message instead.
#[tokio::test]
async fn two_launches_of_a_thread_start_claude_code_the_same() {
    use ochre_engine::tools::{McpServer, McpTransport};
    let e = env().await;
    e.ochre.set_mcp_port(4321);
    let log = e.log_args();
    let mut settings = e.ochre.settings();
    for name in ["zebra", "docs", "alpha"] {
        let transport = McpTransport::Http {
            oauth: None,
            url: format!("https://{name}.example.com/mcp"),
            headers: vec![],
        };
        settings.mcp_servers.insert(
            name.into(),
            McpServer {
                enabled: true,
                transport,
            },
        );
    }
    settings.disabled_skills = vec!["deploy".into(), "audit".into()];
    e.ochre.update_settings(settings).unwrap();
    e.claude(|c| c.args = vec!["--settings".into(), r#"{"z":1,"a":{"y":1,"b":2}}"#.into()]);

    let thread = e.start("hello", Some(OPUS)).await;
    e.idle(&thread).await;
    // What happens to a thread between two launches, and is not for the start of its prompt.
    e.ochre
        .rename_thread(&thread, "Another title")
        .await
        .unwrap();
    e.ochre.disconnect_session(&thread).await.unwrap();
    std::fs::write(e.dirs.1.path().join("new.txt"), "changed").unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    e.send(&thread, "again").await;
    // The session's own restart, and another thread, which shares the tools and system prompt.
    e.send(&thread, "die").await;
    e.send(&thread, "again").await;
    let other = e.start("hello", Some(OPUS)).await;
    e.idle(&other).await;

    let starts: Vec<Vec<String>> = logged(&log)
        .into_iter()
        .map(|args| {
            let mut kept = Vec::new();
            let mut args = args.into_iter();
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    // The conversation, which the cache is about.
                    "--resume" => drop(args.next()),
                    "--mcp-config" => {
                        let mut config: Value =
                            serde_json::from_str(&args.next().unwrap()).unwrap();
                        // Its order is kept: `config` prints as it was written.
                        let token = &mut config["mcpServers"]["ochre"]["headers"]["Authorization"];
                        assert!(token.as_str().unwrap().starts_with("Bearer "));
                        *token = "per session".into();
                        kept.push(config.to_string());
                    }
                    _ => kept.push(arg),
                }
            }
            kept
        })
        .collect();
    assert_eq!(starts.len(), 4);
    for (i, start) in starts.iter().enumerate().skip(1) {
        assert_eq!(start, &starts[0], "launch {}", i + 1);
    }
    let prompt = value_of(&starts[0], "--append-system-prompt").unwrap();
    assert!(prompt.contains("## Ochre"));
    let today = ochre_wire::thread_notify::iso(ochre_core::time::now_millis());
    assert!(!prompt.contains(&today[..10]), "a date changes every day");
}

/// Both are the user's to turn on; without them Claude Code hears nothing of either.
#[tokio::test]
async fn auto_compact_and_the_tasks_cache_lifetime_reach_claude_only_when_set() {
    use ochre_engine::delegation::DelegateTask;
    let e = env().await;
    let (args, vars) = (e.log_args(), e.log_to("OCHRE_FAKE_CLAUDE_ENV_LOG"));
    let config = ochre_testdir::tempdir().unwrap();
    e.claude(|c| {
        let dir = config.path().to_string_lossy().into_owned();
        c.env.insert("CLAUDE_CONFIG_DIR".into(), dir);
    });
    let task = || DelegateTask {
        task: "look around".into(),
        ..Default::default()
    };
    let thread = e.launch("hello").await;
    let child = e.ochre.delegate_task(&thread, task()).await.unwrap();
    e.idle(&child.child_thread_id).await;
    e.idle(&thread).await;
    assert!(
        logged(&args)
            .iter()
            .all(|a| value_of(a, "--settings").is_none())
    );
    let ttl = |line: &Value| line["CLAUDE_CODE_PROMPT_CACHE_TTL"].clone();
    assert!(lines(&vars).iter().all(|l| ttl(l).is_null()));

    // Claude Code's own setting, with a comment as it allows.
    let own = "{\n  // cheaper\n  \"subagentPromptCacheTtl\": \"5m\"\n}";
    std::fs::write(config.path().join("settings.json"), own).unwrap();
    e.claude(|c| {
        c.auto_compact_window = Some(300_000);
        c.args = vec!["--settings".into(), r#"{"env":{"A":"b"}}"#.into()];
    });
    let before = lines(&vars).len();
    let thread = e.launch("hello").await;
    let child = e.ochre.delegate_task(&thread, task()).await.unwrap();
    e.idle(&child.child_thread_id).await;
    let told: Vec<Value> = lines(&vars)[before..].iter().map(ttl).collect();
    assert_eq!(told, [Value::Null, "5m".into()], "the task only");
    let settings: Value =
        serde_json::from_str(&value_of(&logged(&args).pop().unwrap(), "--settings").unwrap())
            .unwrap();
    assert_eq!(settings["autoCompactWindow"], 300_000);
    assert_eq!(
        settings["env"],
        json!({ "A": "b", "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "300000" })
    );
    // An explicit lifetime wins.
    e.claude(|c| {
        c.env
            .insert("CLAUDE_CODE_PROMPT_CACHE_TTL".into(), "1h".into());
    });
    let thread = e.launch("hello").await;
    let child = e.ochre.delegate_task(&thread, task()).await.unwrap();
    e.idle(&child.child_thread_id).await;
    assert_eq!(ttl(&lines(&vars).pop().unwrap()), "1h");
}

/// T3 #63422: the Artifact tools cost a delegated task about 8,000 tokens per request.
#[tokio::test]
async fn a_delegated_task_runs_without_the_artifact_tools_unless_the_user_chose() {
    use ochre_engine::delegation::DelegateTask;
    let e = env().await;
    let vars = e.log_to("OCHRE_FAKE_CLAUDE_ENV_LOG");
    let delegate = async || {
        let before = lines(&vars).len();
        let thread = e.launch("hello").await;
        let task = DelegateTask {
            task: "look around".into(),
            ..Default::default()
        };
        let child = e.ochre.delegate_task(&thread, task).await.unwrap();
        e.idle(&child.child_thread_id).await;
        lines(&vars)[before..]
            .iter()
            .map(|l| l["CLAUDE_CODE_ARTIFACT"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        delegate().await,
        [None, Some("0".to_owned())],
        "the task only"
    );
    // Windows reads names in any case, so any spelling is the user's choice.
    e.claude(|c| {
        c.env.insert("Claude_Code_Artifact".into(), "1".into());
    });
    let chosen = delegate().await;
    assert!(!chosen.contains(&Some("0".to_owned())), "{chosen:?}");
}
