//! Scanning and importing Claude Code's and Codex's saved sessions through the facade, against
//! made-up folders (never the real `~/.claude` or `~/.codex`).
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::settings::ProviderSettings;
use ochre_engine::{Config, Ochre, OchreError};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const WAIT: Duration = Duration::from_secs(30);
const A: &str = "0b1f8c3e-5d2a-4e7b-9c4d-1a2b3c4d5e6f";
const B: &str = "0b1f8c3e-5d2a-4e7b-9c4d-1a2b3c4d5e70";

struct Env {
    ochre: Ochre,
    claude: PathBuf,
    codex: PathBuf,
    repo: PathBuf,
    project: ProjectId,
    _dirs: Vec<ochre_testdir::TempDir>,
}

async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let claude = ochre_testdir::tempdir().unwrap();
    let codex = ochre_testdir::tempdir().unwrap();
    let repo_dir = ochre_testdir::tempdir().unwrap();
    let repo = std::fs::canonicalize(repo_dir.path().join("app"))
        .or_else(|_| {
            std::fs::create_dir_all(repo_dir.path().join("app")).unwrap();
            std::fs::canonicalize(repo_dir.path().join("app"))
        })
        .unwrap();
    let repo = PathBuf::from(repo.to_string_lossy().trim_start_matches(r"\\?\"));
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(
        repo.join(".git/config"),
        "[remote \"origin\"]\n\turl = git@github.com:Acme/App.git\n",
    )
    .unwrap();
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
    // Claude's own folder for this "account": the scan reads it, and so does the provider.
    let mut settings = ochre.settings();
    let mut provider = ProviderSettings::default_for(ProviderKind::ClaudeCode);
    provider.env.insert(
        "CLAUDE_CONFIG_DIR".into(),
        claude.path().to_string_lossy().into_owned(),
    );
    settings
        .providers
        .insert(ProviderKind::ClaudeCode, provider);
    let mut provider = ProviderSettings::default_for(ProviderKind::Codex);
    provider.enabled = true;
    provider.binary = Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-codex")));
    for (key, file) in [
        ("CODEX_HOME", ""),
        ("OCHRE_FAKE_CODEX_LOG", "fake-log.jsonl"),
        ("OCHRE_FAKE_CODEX_STATE", "fake-state.json"),
    ] {
        let value = codex.path().join(file).to_string_lossy().into_owned();
        provider.env.insert(key.into(), value);
    }
    settings.providers.insert(ProviderKind::Codex, provider);
    ochre.update_settings(settings).unwrap();
    let project = ochre
        .create_project("", repo.to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        claude: claude.path().to_path_buf(),
        codex: codex.path().to_path_buf(),
        repo,
        project,
        _dirs: vec![home, claude, codex, repo_dir],
    }
}

fn transcript(claude: &Path, session: &str, cwd: &Path, age_days: f64, turns: usize) -> PathBuf {
    let dir = claude.join("projects").join("C--app");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{session}.jsonl"));
    let mut text = String::new();
    // Sessions that start in the same minute with the same words would look alike to a
    // history import, which skips a thread with the title and start of one it has.
    let skew = usize::from(*session.as_bytes().last().unwrap());
    for i in 0..turns {
        let user = json!({
            "type": "user", "cwd": cwd.to_string_lossy(), "sessionId": session,
            "timestamp": format!("2026-01-01T00:{:02}:00.000Z", (i + skew) % 60),
            "message": { "role": "user", "content": format!("question {i}") }
        });
        let reply = json!({
            "type": "assistant", "sessionId": session,
            "timestamp": format!("2026-01-01T00:{:02}:30.000Z", (i + skew) % 60),
            "message": { "role": "assistant", "model": "claude-test",
                "content": [{ "type": "text", "text": format!("answer {i}") }] }
        });
        text.push_str(&format!("{user}\n{reply}\n"));
    }
    std::fs::write(&path, text).unwrap();
    let mtime = SystemTime::now() - Duration::from_secs_f64(age_days * 86_400.0);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    path
}

fn threads_of(e: &Env) -> Vec<Thread> {
    e.ochre.read(|s| {
        s.threads
            .values()
            .filter(|t| t.project_id == e.project)
            .cloned()
            .collect()
    })
}

#[tokio::test]
async fn the_scan_finds_the_folder_and_knows_it_is_a_project() {
    let e = env().await;
    transcript(&e.claude, A, &e.repo, 3.0, 2);
    transcript(&e.claude, B, &e.repo, 1.0, 1);
    let scan = e.ochre.agent_sessions_scan().await.unwrap();
    assert!(!scan.truncated);
    let [c] = scan.candidates.as_slice() else {
        panic!("{scan:?}");
    };
    assert_eq!(c.title, "app");
    assert_eq!(c.thread_count, 2);
    assert!(c.already_imported);
    assert_eq!(c.project_id.as_ref(), Some(&e.project));
    assert_eq!(c.sources, [ProviderKind::ClaudeCode]);
    let git = c.git.clone().unwrap();
    assert_eq!(git.remote_key.as_deref(), Some("github.com/acme/app"));
    assert_eq!(git.repository.as_deref(), Some("Acme/App"));
    // The scan is JSON for agents and the CLI.
    let json = serde_json::to_value(&scan).unwrap();
    assert_eq!(json["candidates"][0]["thread_count"], 2);
}

#[tokio::test]
async fn an_import_creates_resumable_threads_once() {
    let e = env().await;
    transcript(&e.claude, A, &e.repo, 3.0, 2);
    transcript(&e.claude, B, &e.repo, 1.0, 1);
    transcript(
        &e.claude,
        "0b1f8c3e-5d2a-4e7b-9c4d-1a2b3c4d5e71",
        &e.repo,
        45.0,
        1,
    );
    let first = e
        .ochre
        .agent_sessions_import(&e.project, Some(e.repo.to_str().unwrap()))
        .await
        .unwrap();
    assert_eq!((first.imported_count, first.skipped_count), (2, 0));
    let mut threads = threads_of(&e);
    threads.sort_by_key(|t| t.updated_at);
    assert_eq!(threads.len(), 2);
    let t = &threads[0];
    assert_eq!(t.provider_session_id.as_deref(), Some(A));
    assert_eq!(t.permission_mode, PermissionMode::FullAccess);
    assert_eq!(t.title, "question 0");
    assert!(t.shelf.settled_at.is_some());
    let view = e.ochre.read_thread(&t.id).unwrap();
    assert_eq!(view.turns.len(), 2);
    let texts: Vec<_> = view
        .items
        .iter()
        .map(|i| match &i.kind {
            ItemKind::UserMessage { text } | ItemKind::AssistantText { text } => text.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(texts, ["question 0", "answer 0", "question 1", "answer 1"]);

    let again = e
        .ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    assert_eq!((again.imported_count, again.skipped_count), (0, 0));
    assert_eq!(threads_of(&e).len(), 2, "nothing twice");

    // A deleted thread is a session no longer imported, so it comes back, as in T3.
    e.ochre.delete_thread(&t.id).await.unwrap();
    let back = e
        .ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    assert_eq!(back.imported_count, 1);
    assert_eq!(threads_of(&e).len(), 2);
}

#[tokio::test]
async fn a_changed_transcript_updates_a_thread_nobody_continued() {
    let e = env().await;
    transcript(&e.claude, A, &e.repo, 3.0, 2);
    e.ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    let id = threads_of(&e)[0].id.clone();
    let texts = |e: &Env, id: &ThreadId| -> Vec<String> {
        e.ochre
            .read_thread(id)
            .unwrap()
            .items
            .iter()
            .filter_map(|i| match &i.kind {
                ItemKind::UserMessage { text } | ItemKind::AssistantText { text } => {
                    Some(text.clone())
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(texts(&e, &id).len(), 4);

    // The session went on in Claude: the next import takes the new messages in.
    transcript(&e.claude, A, &e.repo, 2.0, 3);
    let again = e
        .ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    assert_eq!((again.imported_count, again.skipped_count), (0, 0));
    assert_eq!(threads_of(&e).len(), 1);
    assert_eq!(
        texts(&e, &id),
        [
            "question 0",
            "answer 0",
            "question 1",
            "answer 1",
            "question 2",
            "answer 2"
        ]
    );
    assert_eq!(e.ochre.read_thread(&id).unwrap().turns.len(), 3);

    // Once the thread has a turn of its own, the transcript no longer replaces anything.
    e.ochre.send(&id, "mine").await.unwrap();
    e.ochre.wait(&id, WAIT).await.unwrap();
    let before = texts(&e, &id);
    transcript(&e.claude, A, &e.repo, 1.0, 4);
    e.ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    assert_eq!(texts(&e, &id), before);
}

#[tokio::test]
async fn an_imported_thread_goes_on_in_the_same_claude_session() {
    let e = env().await;
    transcript(&e.claude, A, &e.repo, 1.0, 1);
    e.ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    let thread = threads_of(&e).pop().unwrap().id;
    e.ochre.send(&thread, "and then?").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let view = e.ochre.read_thread(&thread).unwrap();
    assert_eq!(view.summary.thread.provider_session_id.as_deref(), Some(A));
    assert!(view.items.iter().any(
        |i| matches!(&i.kind, ItemKind::AssistantText { text } if text.starts_with("echo: and then?"))
    ));
    // Claude looks a conversation up under the folder it runs in: the provider carried it.
    let carried: Vec<_> = std::fs::read_dir(e.claude.join("projects"))
        .unwrap()
        .flatten()
        .filter(|d| d.path().join(format!("{A}.jsonl")).is_file())
        .collect();
    assert_eq!(carried.len(), 2);
}

#[tokio::test]
async fn an_import_refuses_a_project_that_moved_or_is_gone() {
    let e = env().await;
    transcript(&e.claude, A, &e.repo, 1.0, 1);
    let moved = e
        .ochre
        .agent_sessions_import(&e.project, Some("C:/somewhere/else"))
        .await
        .unwrap_err();
    assert!(
        matches!(&moved, OchreError::Command(CommandError::Conflict(m)) if m == &format!(
            "Project '{}' changed directories. Scan for projects again before importing history.",
            e.project
        )),
        "{moved}"
    );
    let missing = e
        .ochre
        .agent_sessions_import(&ProjectId::from("nope"), None)
        .await
        .unwrap_err();
    assert!(
        matches!(&missing, OchreError::Command(CommandError::NotFound(m)) if m == "Project 'nope' does not exist."),
        "{missing}"
    );
    assert!(threads_of(&e).is_empty());
}

const ROLLOUT: &str = "019fcfd6-17bb-72f0-ae12-a1f2dee6e3e5";

/// A made-up Codex rollout, written a minute ago.
fn rollout(e: &Env, session: &str, turns: usize) -> PathBuf {
    let dir = e.codex.join("sessions/2026/12/20");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("rollout-2026-12-20T10-00-00-{session}.jsonl"));
    let mut text = format!(
        "{}\n",
        json!({ "timestamp": "2026-12-20T10:00:00Z", "type": "session_meta",
                "payload": { "id": session, "cwd": e.repo.to_string_lossy(), "source": "cli" } })
    );
    for n in 0..turns {
        for record in [
            json!({ "timestamp": "2026-12-20T10:00:01Z", "type": "event_msg",
                    "payload": { "type": "user_message", "message": format!("ask {n}") } }),
            json!({ "timestamp": "2026-12-20T10:00:02Z", "type": "response_item",
                    "payload": { "type": "message", "role": "assistant",
                        "content": [{ "type": "output_text", "text": format!("answer {n}") }] } }),
        ] {
            text.push_str(&format!("{record}\n"));
        }
    }
    std::fs::write(&path, text).unwrap();
    let written = SystemTime::now() - Duration::from_secs(60 - turns as u64 * 10);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(written)
        .unwrap();
    path
}

fn texts(e: &Env, thread: &ThreadId) -> Vec<String> {
    e.ochre.read(|s| {
        s.items_of(thread)
            .filter_map(|i| match &i.kind {
                ItemKind::UserMessage { text } | ItemKind::AssistantText { text } => {
                    Some(text.clone())
                }
                _ => None,
            })
            .collect()
    })
}

#[tokio::test]
async fn codex_sessions_come_in_once_beside_claudes_and_go_on() {
    let e = env().await;
    transcript(&e.claude, A, &e.repo, 1.0, 1);
    rollout(&e, ROLLOUT, 1);
    std::fs::write(
        e.codex.join("session_index.jsonl"),
        format!(
            "{}\n",
            json!({ "id": ROLLOUT, "thread_name": "Named by me" })
        ),
    )
    .unwrap();
    let scan = e.ochre.agent_sessions_scan().await.unwrap();
    assert_eq!(scan.candidates.len(), 1);
    assert_eq!(
        scan.candidates[0].sources,
        [ProviderKind::ClaudeCode, ProviderKind::Codex]
    );
    assert_eq!(scan.candidates[0].thread_count, 2);

    let done = e
        .ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    assert_eq!((done.imported_count, done.skipped_count), (2, 0));
    let thread = threads_of(&e)
        .into_iter()
        .find(|t| t.provider == ProviderKind::Codex)
        .unwrap();
    assert_eq!(thread.title, "Named by me");
    assert_eq!(thread.provider_session_id.as_deref(), Some(ROLLOUT));
    assert!(!thread.archived && thread.shelf.settled_at.is_some());
    let again = e
        .ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    assert_eq!((again.imported_count, again.skipped_count), (0, 0));

    // It grew in Codex meanwhile: a thread nobody went on with takes the rest in.
    rollout(&e, ROLLOUT, 2);
    e.ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    assert_eq!(
        texts(&e, &thread.id),
        ["ask 0", "answer 0", "ask 1", "answer 1"]
    );

    // The next message goes on in the same Codex thread.
    e.ochre.send(&thread.id, "and now").await.unwrap();
    e.ochre.wait(&thread.id, WAIT).await.unwrap();
    assert!(
        texts(&e, &thread.id)
            .pop()
            .unwrap()
            .starts_with("echo: and now")
    );
    let log = std::fs::read_to_string(e.codex.join("fake-log.jsonl")).unwrap();
    let resumed = log
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["method"] == "thread/resume")
        .unwrap();
    assert_eq!(resumed["params"]["threadId"], ROLLOUT);
    assert!(!log.contains("thread/start"));
}

#[tokio::test]
async fn a_conversation_ochre_runs_itself_is_not_imported() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(ochre_engine::LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::Codex,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hi".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let own = e
        .ochre
        .read(|s| s.threads[&thread].provider_session_id.clone())
        .unwrap();
    rollout(&e, ROLLOUT, 1);
    // Codex writes a rollout for that conversation too.
    let path = rollout(&e, "019fcfd6-2883-77e0-9013-4410ede70371", 1);
    let text = std::fs::read_to_string(&path).unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::write(
        &path,
        text.replace("019fcfd6-2883-77e0-9013-4410ede70371", &own),
    )
    .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let done = e
        .ochre
        .agent_sessions_import(&e.project, None)
        .await
        .unwrap();
    assert_eq!((done.imported_count, done.skipped_count), (1, 0));

    // Turned off, Codex's folder is not read.
    let mut settings = e.ochre.settings();
    let mut codex = settings.provider(ProviderKind::Codex);
    codex.enabled = false;
    settings.providers.insert(ProviderKind::Codex, codex);
    e.ochre.update_settings(settings).unwrap();
    let scan = e.ochre.agent_sessions_scan().await.unwrap();
    assert!(scan.candidates.is_empty());
}
