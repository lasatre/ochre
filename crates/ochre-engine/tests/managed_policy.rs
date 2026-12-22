//! The managed policy enforced by the real facade (T3's `ManagedPolicy` behaviours): locked
//! settings, the permission ceiling, allowed providers and webhook tasks.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::policy::{ManagedPolicy, PolicyDocument};
use ochre_engine::scheduled_tasks::{Schedule, TaskInput};
use ochre_engine::scheduled_webhooks::{WebhookConfig, WebhookRequest};
use ochre_engine::store::Store;
use ochre_engine::{Config, LaunchThread, Ochre, OchreError};
use serde_json::json;
use std::path::PathBuf;

async fn open(
    policy: serde_json::Value,
) -> (
    Ochre,
    ProjectId,
    ochre_testdir::TempDir,
    ochre_testdir::TempDir,
) {
    let home = ochre_testdir::tempdir().unwrap();
    let folder = ochre_testdir::tempdir().unwrap();
    let config = Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    };
    let store = Store::open(&home.path().join("ochre.sqlite")).unwrap();
    let document = PolicyDocument::decode(&policy).unwrap();
    let policy = ManagedPolicy::from_document("test", Some(document)).unwrap();
    let ochre = Ochre::with_policy(config, store, policy).await.unwrap();
    let project = ochre
        .create_project("", folder.path().to_str().unwrap())
        .await
        .unwrap();
    (ochre, project, home, folder)
}

fn doc(extra: serde_json::Value) -> serde_json::Value {
    let mut d = json!({ "schemaVersion": 1, "organization": "Example Corp" });
    for (k, v) in extra.as_object().unwrap() {
        d[k] = v.clone();
    }
    d
}

fn launch(project: &ProjectId, provider: ProviderKind, mode: PermissionMode) -> LaunchThread {
    LaunchThread {
        project_id: project.clone(),
        title: String::new(),
        provider,
        provider_instance: None,
        model: None,
        model_options: Default::default(),
        permission_mode: mode,
        prompt: Some("hi".into()),
        delegated_from: None,
    }
}

fn message(e: OchreError) -> String {
    e.to_string()
}

#[tokio::test]
async fn locked_settings_cannot_be_changed_and_defaults_apply() {
    let (ochre, _p, _h, _f) = open(doc(json!({
        "settings": {
            "confirm_terminal_close": { "value": false, "locked": true },
            "auto_titles": { "value": false, "locked": false }
        }
    })))
    .await;
    let settings = ochre.settings();
    assert!(!settings.confirm_terminal_close);
    assert!(!settings.auto_titles);

    let mut edit = settings.clone();
    edit.confirm_terminal_close = true;
    let err = ochre.update_settings(edit).unwrap_err();
    assert_eq!(
        message(err),
        "confirm_terminal_close is managed by Example Corp and cannot be changed."
    );

    let mut edit = settings.clone();
    edit.auto_titles = true;
    edit.follow_up = ochre_engine::settings::FollowUp::Queue;
    ochre.update_settings(edit).unwrap();
    let now = ochre.settings();
    assert!(now.auto_titles);
    assert!(!now.confirm_terminal_close);
    // The user's own value stays on disk under the lock.
    let stored = std::fs::read_to_string(ochre.config().home.join("settings.json")).unwrap();
    assert!(
        stored.contains("\"confirm_terminal_close\": true"),
        "{stored}"
    );
}

#[tokio::test]
async fn the_ceiling_stops_threads_above_it() {
    let (ochre, project, _h, _f) = open(doc(json!({
        "limits": { "maxRuntimeMode": "auto-accept-edits" }
    })))
    .await;
    let err = ochre
        .launch_thread(launch(
            &project,
            ProviderKind::ClaudeCode,
            PermissionMode::FullAccess,
        ))
        .await
        .unwrap_err();
    assert_eq!(
        message(err),
        "Example Corp limits threads to Auto-accept edits."
    );

    let (thread, _) = ochre
        .launch_thread(launch(
            &project,
            ProviderKind::ClaudeCode,
            PermissionMode::AcceptEdits,
        ))
        .await
        .unwrap();
    ochre
        .wait(&thread, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    let thread_model = ochre.read(|s| s.threads[&thread].model.clone());
    let err = ochre
        .set_thread_settings(
            &thread,
            thread_model,
            Default::default(),
            PermissionMode::FullAccess,
        )
        .await
        .unwrap_err();
    assert_eq!(
        message(err),
        "Example Corp limits threads to Auto-accept edits."
    );
}

#[tokio::test]
async fn providers_the_policy_leaves_out_cannot_start_a_thread() {
    let (ochre, project, _h, _f) = open(doc(json!({
        "limits": { "providers": { "allowedDrivers": ["opencode"] } }
    })))
    .await;
    let err = ochre
        .launch_thread(launch(
            &project,
            ProviderKind::ClaudeCode,
            PermissionMode::Supervised,
        ))
        .await
        .unwrap_err();
    assert_eq!(
        message(err),
        "Example Corp's policy does not allow the Claude provider."
    );
    assert!(!ochre.settings().provider(ProviderKind::ClaudeCode).enabled);
}

#[tokio::test]
async fn webhook_tasks_are_blocked_and_report_why() {
    let (ochre, project, _h, _f) = open(doc(json!({ "limits": { "webhookTasks": false } }))).await;
    let task = ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some("on call".into()),
            schedule: Some(Schedule::Webhook(WebhookConfig::default())),
            project_id: Some(project.clone()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        ochre.task_blocked_by_policy(&task).as_deref(),
        Some("Example Corp's policy does not allow webhook tasks.")
    );
    let token = task.webhook_token.clone().unwrap();
    let answer = ochre
        .trigger_webhook(
            &task.id,
            &token,
            WebhookRequest {
                method: "POST".into(),
                path: String::new(),
                query: vec![],
                headers: vec![],
                body: b"{}".to_vec(),
                received_at: 0,
            },
        )
        .await;
    assert_eq!(answer.status, 403);
    assert_eq!(answer.body, json!({ "error": "blocked_by_policy" }));
    assert!(ochre.webhook_deliveries(&task.id).is_empty());
}

#[tokio::test]
async fn workflow_hooks_are_blocked_by_the_webhook_limit() {
    let (ochre, _project, _h, _f) = open(doc(json!({ "limits": { "webhookTasks": false } }))).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while ochre.workflows().is_none() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let answer = ochre
        .workflow_hook(
            "deploy.on-push",
            "token",
            ochre_engine::workflows::HookRequest {
                method: "POST".into(),
                headers: vec![],
                query: String::new(),
                body: b"{}".to_vec(),
            },
        )
        .expect("a workflow hook id is answered");
    assert_eq!(answer.status, 403);
    assert_eq!(answer.body, json!({ "error": "blocked_by_policy" }));
}

#[tokio::test]
async fn a_policy_that_turns_update_checks_off_also_stops_the_model_list() {
    use ochre_engine::model_manifest::{Refresh, Source};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/m.json", listener.local_addr().unwrap());
    let (ochre, _p, _h, _f) = open(doc(json!({
        "settings": { "provider_update_checks": { "value": false, "locked": true } }
    })))
    .await;
    ochre.use_model_manifest(Source::Url(url));
    assert!(!ochre.refresh_models(Refresh::Now).await);
    ochre.provider_status(ProviderKind::ClaudeCode, true).await;
    assert!(!ochre.refresh_models(Refresh::Due).await);
    assert!(listener.accept().is_err(), "nobody connected");
}
