//! What an ACP agent's session is told and keeps: Plan mode however a turn starts, the model the
//! agent refused, a conversation after its process died.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::delegation::DelegateTask;
use ochre_engine::scheduled_tasks::{Schedule, TaskInput, ThreadMode};
use ochre_engine::{Config, LaunchThread, Ochre};
use std::path::PathBuf;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);
const PATH: &str = "/src/app.ts crashes on startup.";

struct Env {
    ochre: Ochre,
    project: ProjectId,
    _dirs: (ochre_testdir::TempDir, ochre_testdir::TempDir),
}

async fn env(vars: &[(&str, &str)]) -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let root = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-acp"))),
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let mut settings = ochre.settings();
    let mut p = settings.provider(ProviderKind::OpenCode);
    for (k, v) in vars {
        p.env.insert((*k).into(), (*v).into());
    }
    settings.providers.insert(ProviderKind::OpenCode, p);
    ochre.update_settings(settings).unwrap();
    let project = ochre
        .create_project("", root.path().to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        project,
        _dirs: (home, root),
    }
}

impl Env {
    async fn launch(
        &self,
        provider: ProviderKind,
        mode: PermissionMode,
        prompt: Option<&str>,
    ) -> ThreadId {
        let (thread, _) = self
            .ochre
            .launch_thread(LaunchThread {
                project_id: self.project.clone(),
                title: "t".into(),
                provider,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: mode,
                prompt: prompt.map(str::to_owned),
                delegated_from: None,
            })
            .await
            .unwrap();
        if prompt.is_some_and(|p| p != "hang") {
            self.ochre.wait(&thread, WAIT).await.unwrap();
        }
        thread
    }

    async fn send(&self, thread: &ThreadId, prompt: &str) -> String {
        self.ochre.send(thread, prompt).await.unwrap();
        let activity = self.ochre.wait(thread, WAIT).await.unwrap();
        assert_ne!(activity, ThreadActivity::Running, "the turn never ended");
        self.last(thread)
    }

    fn last(&self, thread: &ThreadId) -> String {
        self.ochre.read(|s| {
            s.items_of(thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::AssistantText { text } => Some(text.clone()),
                    _ => None,
                })
                .last()
                .unwrap_or_default()
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_mode_reaches_an_acp_agent_however_a_path_prompt_arrives() {
    use PermissionMode::{Plan, Supervised};
    use ProviderKind::{ClaudeCode, OpenCode};
    let e = env(&[]).await;
    let mut said: Vec<(&str, String)> = vec![];

    let thread = e.launch(OpenCode, Plan, Some(PATH)).await;
    said.push(("launched", e.last(&thread)));

    let thread = e.launch(OpenCode, Plan, None).await;
    said.push(("sent", e.send(&thread, PATH).await));

    // Queued behind a turn the user stops, then sent.
    let thread = e.launch(OpenCode, Plan, None).await;
    e.ochre.send(&thread, "/hold on").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    e.ochre.send(&thread, "hang").await.unwrap();
    e.ochre.send(&thread, PATH).await.unwrap();
    let queued = e.ochre.read(|s| {
        s.turns_of(&thread)
            .find(|t| t.waiting)
            .map(|t| t.id.clone())
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    e.ochre.interrupt(&thread).await.unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    while e
        .ochre
        .read(|s| s.turns[&queued].waiting && !s.turns[&queued].held)
    {
        assert!(std::time::Instant::now() < deadline, "the turn never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if e.ochre.read(|s| s.turns[&queued].waiting) {
        e.ochre.send_queued_now(&queued).await.unwrap();
    }
    e.ochre.wait(&thread, WAIT).await.unwrap();
    said.push(("queued", e.last(&thread)));

    let task = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some(PATH.into()),
            schedule: Some(Schedule::Interval {
                every_ms: 3_600_000,
            }),
            project_id: Some(e.project.clone()),
            provider: Some(OpenCode),
            permission_mode: Some(Plan),
            thread_mode: Some(ThreadMode::NewThread),
            ..Default::default()
        })
        .unwrap();
    let thread = e
        .ochre
        .run_scheduled_task_as_due(&task.id)
        .await
        .unwrap()
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    said.push(("scheduled", e.last(&thread)));

    // A planning parent's delegate plans too.
    let parent = e.launch(ClaudeCode, Plan, None).await;
    let child = e
        .ochre
        .delegate_task(
            &parent,
            DelegateTask {
                task: PATH.into(),
                provider: Some(OpenCode),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .task_id;
    e.ochre.wait(&child, WAIT).await.unwrap();
    assert_eq!(e.ochre.read(|s| s.threads[&child].permission_mode), Plan);
    said.push(("delegated", e.last(&child)));

    // An open thread put in Plan mode, then resumed by a new process.
    let thread = e.launch(OpenCode, Supervised, Some("hi")).await;
    e.ochre
        .set_thread_settings(&thread, None, Default::default(), Plan)
        .await
        .unwrap();
    said.push(("switched to Plan", e.send(&thread, PATH).await));

    // Another provider's planning thread handed over.
    let thread = e.launch(ClaudeCode, Plan, Some("hi")).await;
    e.ochre
        .switch_provider(
            &thread,
            ProviderSelection {
                provider: OpenCode,
                instance: None,
                model: None,
                model_options: Default::default(),
            },
        )
        .await
        .unwrap();
    said.push(("handed over", e.send(&thread, PATH).await));

    for (how, said) in said {
        assert!(said.contains(PATH), "{how}: {said}");
        assert!(said.ends_with("told=plan]"), "{how}: {said}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_mode_is_the_agents_own_where_it_has_one() {
    let e = env(&[("OCHRE_FAKE_ACP_PLAN_MODE", "1")]).await;
    // It holds even for a command, which goes as typed.
    let thread = e
        .launch(
            ProviderKind::OpenCode,
            PermissionMode::Plan,
            Some("/fix it"),
        )
        .await;
    let said = e.last(&thread);
    assert!(said.starts_with("echo: /fix it ["), "{said}");
    assert!(said.contains("mode=plan"), "{said}");
    let thread = e
        .launch(
            ProviderKind::OpenCode,
            PermissionMode::Supervised,
            Some("hi"),
        )
        .await;
    assert!(e.last(&thread).contains("mode=ask"));
}

/// Agents that read their settings at the start get a new process, but not in the middle of a turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_picked_during_a_turn_waits_for_the_next() {
    let e = env(&[]).await;
    let thread = e
        .launch(ProviderKind::OpenCode, PermissionMode::Supervised, None)
        .await;
    e.ochre.send(&thread, "hang").await.unwrap();
    let status = || {
        e.ochre
            .read(|s| s.turns_of(&thread).next().map(|t| t.status.clone()))
    };
    while status() != Some(TurnStatus::Running) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pick = |mode| {
        e.ochre
            .set_thread_settings(&thread, Some("big".into()), Default::default(), mode)
    };
    pick(PermissionMode::Supervised).await.unwrap();
    let refused = pick(PermissionMode::Plan).await.unwrap_err().to_string();
    assert!(refused.contains("Stop the current turn"), "{refused}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(status(), Some(TurnStatus::Running));
    e.ochre.interrupt(&thread).await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert!(e.send(&thread, "hi").await.contains("model=big"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_model_leaves_the_thread_on_the_one_that_runs() {
    let e = env(&[("OCHRE_FAKE_ACP_REFUSE_MODEL", "1")]).await;
    let thread = e
        .launch(ProviderKind::OpenCode, PermissionMode::Supervised, None)
        .await;
    e.ochre
        .set_thread_settings(
            &thread,
            Some("big".into()),
            Default::default(),
            PermissionMode::Supervised,
        )
        .await
        .unwrap();
    assert!(e.send(&thread, "hi").await.contains("model=small"));
    let model = || e.ochre.read(|s| s.threads[&thread].model.clone());
    assert_eq!(model().as_deref(), Some("small"));
    // Picked again, it is asked for again.
    e.ochre
        .set_thread_settings(
            &thread,
            Some("big".into()),
            Default::default(),
            PermissionMode::Supervised,
        )
        .await
        .unwrap();
    e.send(&thread, "again").await;
    assert_eq!(model().as_deref(), Some("small"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_keeps_its_conversation_when_the_agent_dies() {
    let e = env(&[("OCHRE_FAKE_ACP_SESSIONS", "1")]).await;
    let thread = e
        .launch(
            ProviderKind::OpenCode,
            PermissionMode::Supervised,
            Some("hi"),
        )
        .await;
    e.send(&thread, "crash").await;
    e.send(&thread, "still there?").await;
    // The fake's loaded session answers under the id it was asked for.
    let session = e
        .ochre
        .read(|s| s.threads[&thread].provider_session_id.clone());
    assert_eq!(session.as_deref(), Some("fake-session"));
    let loaded = e.last(&thread);
    assert!(loaded.contains("loaded=1"), "{loaded}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_whose_session_is_gone_goes_on_with_its_history() {
    let e = env(&[("OCHRE_FAKE_ACP_SESSIONS", "lost")]).await;
    let thread = e
        .launch(
            ProviderKind::OpenCode,
            PermissionMode::Supervised,
            Some("fix the parser"),
        )
        .await;
    e.ochre
        .set_thread_settings(&thread, None, Default::default(), PermissionMode::Plan)
        .await
        .unwrap();
    e.send(&thread, "again").await;
    let failed = e.ochre.read(|s| {
        s.turns_of(&thread)
            .last()
            .map(|t| t.status.clone())
            .unwrap()
    });
    assert!(matches!(failed, TurnStatus::Failed { .. }), "{failed:?}");
    let said = e.send(&thread, "again").await;
    assert!(said.contains("fix the parser"), "{said}");
    assert!(said.contains("User message:\nagain"), "{said}");
}
