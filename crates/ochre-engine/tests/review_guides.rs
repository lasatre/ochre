//! Review guides end to end: the fake `gh`, a local bare repository standing in for GitHub's git
//! side (with `refs/pull/N/head`), and the scripted fake Claude as the reading agent.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::pr_page_ops::PageRef;
use ochre_engine::pr_watch::TargetInput;
use ochre_engine::pull_requests::{CreateArgs, PrScope};
use ochre_engine::review_guide::Run;
use ochre_engine::{Config, LaunchThread, Ochre};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(30);

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

struct Env {
    ochre: Ochre,
    thread: ThreadId,
    repo: PathBuf,
    scope: PrScope,
    bare: PathBuf,
    project: ProjectId,
    home: PathBuf,
    _dirs: Vec<ochre_testdir::TempDir>,
}

/// A checkout on branch `feat` whose `origin` is `github.com/o/r`, with pushes going to a local
/// bare repository.
async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo_dir = ochre_testdir::tempdir().unwrap();
    let bare_dir = ochre_testdir::tempdir().unwrap();
    let repo = repo_dir.path().to_path_buf();
    git(bare_dir.path(), &["init", "-q", "--bare"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("readme.txt"), "hi\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    git(
        &repo,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    // Never the real host.
    git(&repo, &["config", "http.proxy", "http://127.0.0.1:9"]);
    let bare = bare_dir.path().to_string_lossy().replace('\\', "/");
    git(
        &repo,
        &[
            "config",
            &format!("url.{bare}.insteadOf"),
            "https://github.com/o/r.git",
        ],
    );
    git(&repo, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(repo.join("feature.txt"), "x\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "feature"]);
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gh"))),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let project = ochre
        .create_project("", repo.to_str().unwrap())
        .await
        .unwrap();
    let project_id = project.clone();
    let (thread, _) = ochre
        .launch_thread(LaunchThread {
            project_id: project,
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hello".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    ochre.wait(&thread, WAIT).await.unwrap();
    let scope = ochre.pr_scope(Some(&thread), None).unwrap();
    Env {
        ochre,
        thread,
        repo,
        scope,
        bare: bare_dir.path().to_path_buf(),
        project: project_id,
        home: home.path().to_path_buf(),
        _dirs: vec![home, repo_dir, bare_dir],
    }
}

impl Env {
    fn state_path(&self) -> PathBuf {
        self.repo.join(".git/ochre-fake-gh.json")
    }
    fn state(&self) -> Value {
        std::fs::read_to_string(self.state_path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| json!({ "pulls": [] }))
    }
    fn set_state(&self, v: Value) {
        std::fs::write(self.state_path(), v.to_string()).unwrap();
    }
    /// Edits the fake's pull request `n`.
    fn edit(&self, n: u64, f: impl FnOnce(&mut Value)) {
        let mut state = self.state();
        let pulls = state["pulls"].as_array_mut().unwrap();
        f(pulls.iter_mut().find(|p| p["number"] == n).unwrap());
        self.set_state(state);
    }
    async fn open_pr(&self) -> Value {
        let created = self
            .ochre
            .pr_create(
                &self.thread,
                &CreateArgs {
                    title: "Add feature".into(),
                    body: "Does x.".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(created["created"], true, "{created}");
        created
    }
}

fn head_of(dir: &Path, rev: &str) -> String {
    let out = std::process::Command::new("git")
        .args(["rev-parse", rev])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Opens pull request 1 for `feat`, publishes `main` and `refs/pull/1/head` on the bare
/// repository, and makes the fake report the real head.
async fn prepared() -> (Env, PageRef, String) {
    let e = env().await;
    e.open_pr().await;
    git(&e.repo, &["push", "-q", "origin", "main"]);
    let head = head_of(&e.repo, "feat");
    git(&e.bare, &["update-ref", "refs/pull/1/head", &head]);
    e.edit(1, |p| p["head"]["sha"] = json!(head));
    let r = PageRef {
        project_id: e.project.clone(),
        host: "github.com".into(),
        repository: "o/r".into(),
        number: 1,
    };
    (e, r, head)
}

fn claude_settings(
    settings: &mut ochre_engine::settings::Settings,
) -> &mut ochre_engine::settings::ProviderSettings {
    settings
        .providers
        .entry(ProviderKind::ClaudeCode)
        .or_insert_with(|| {
            ochre_engine::settings::ProviderSettings::default_for(ProviderKind::ClaudeCode)
        })
}

fn turn_on(e: &Env) {
    let mut settings = e.ochre.settings();
    settings.source_control.review_guides_enabled = true;
    e.ochre.update_settings(settings).unwrap();
}

async fn finish(e: &Env, r: &PageRef) -> ochre_engine::review_guide::GuideResult {
    for _ in 0..300 {
        let got = e.ochre.guide_get(r).await.unwrap();
        if !matches!(got.run, Some(Run::Running { .. })) {
            return got;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the guide run did not finish");
}

#[tokio::test]
async fn a_guide_run_reads_a_temporary_checkout_and_stores_the_cleaned_tour() {
    let (e, r, head) = prepared().await;
    // Guides are off until Settings turn them on.
    let off = e.ochre.guide_generate(&r).await.unwrap_err();
    assert!(off.contains("Review guides are off"), "{off}");
    turn_on(&e);
    let script = e.home.join("guide.json");
    std::fs::write(
        &script,
        json!({ "stops": [{
            "title": "The feature file",
            "summary": "Adds a file.",
            "attention": { "kind": "product", "note": "Is this the right name?" },
            "excerpts": [{ "path": "feature.txt", "side": "new", "start": 1, "end": 40, "caption": "x" }],
            "files": [{ "path": "nowhere.txt", "note": "" }],
            "notes": [{ "path": "feature.txt", "line": 1, "title": "Why", "body": "Because." },
                      { "path": "feature.txt", "line": 9, "title": "Outside", "body": "" }],
            "questions": ["Why a text file?", " "],
        }] })
        .to_string(),
    )
    .unwrap();
    let log = e.home.join("oneshot.json");
    let mut settings = e.ochre.settings();
    let claude = claude_settings(&mut settings);
    claude.env.insert(
        "OCHRE_FAKE_CLAUDE_GUIDE".into(),
        script.to_string_lossy().into_owned(),
    );
    claude.env.insert(
        "OCHRE_FAKE_CLAUDE_ONESHOT_LOG".into(),
        log.to_string_lossy().into_owned(),
    );
    e.ochre.update_settings(settings).unwrap();
    let (first, started) = e.ochre.guide_generate(&r).await.unwrap();
    assert!(started);
    assert!(matches!(first.run, Some(Run::Running { ref head_sha, .. }) if *head_sha == head));
    let (_, again) = e.ochre.guide_generate(&r).await.unwrap();
    assert!(!again, "a run for the same head is joined");

    let done = finish(&e, &r).await;
    assert!(done.run.is_none(), "{done:?}");
    assert_eq!(done.current_head_sha.as_deref(), Some(head.as_str()));
    let guide = done.guide.expect("stored");
    assert_eq!(guide.head_sha, head);
    assert_eq!(guide.model, "sonnet");
    assert_eq!(
        guide.stops.len(),
        1,
        "every changed file is placed: {guide:?}"
    );
    let stop = &guide.stops[0];
    assert_eq!(stop.excerpts.len(), 1);
    assert_eq!(
        (stop.excerpts[0].start, stop.excerpts[0].end),
        (1, 1),
        "clamped to the hunk"
    );
    assert_eq!(stop.notes.len(), 1);
    assert_eq!(stop.questions, ["Why a text file?"]);
    assert!(stop.files.is_empty());

    // The agent read the head's checkout, read-only, with T3's prompt.
    let ran: Value = serde_json::from_str(&std::fs::read_to_string(&log).unwrap()).unwrap();
    let args: Vec<String> = ran["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_owned())
        .collect();
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--tools" && w[1] == "Read,Grep,Glob,Bash")
    );
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--permission-mode" && w[1] == "dontAsk")
    );
    assert!(
        ran["prompt"]
            .as_str()
            .unwrap()
            .contains("<pr_title>Add feature</pr_title>")
    );
    let cwd = ran["cwd"].as_str().unwrap();
    assert!(cwd.contains("review-guide-scratch"), "{cwd}");
    // And the temporary checkout and its ref are gone.
    assert!(!Path::new(cwd).exists());
    let refs = std::process::Command::new("git")
        .args(["for-each-ref", "refs/ochre/review-guide"])
        .current_dir(&e.repo)
        .output()
        .unwrap();
    assert!(
        refs.stdout.is_empty(),
        "{:?}",
        String::from_utf8_lossy(&refs.stdout)
    );
    let worktrees = std::process::Command::new("git")
        .args(["worktree", "list"])
        .current_dir(&e.repo)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&worktrees.stdout).lines().count(),
        1
    );

    // The head moves: the stored guide stays, and reads as stale.
    git(&e.repo, &["commit", "-q", "--allow-empty", "-m", "more"]);
    let moved = head_of(&e.repo, "feat");
    e.edit(1, |p| p["head"]["sha"] = json!(moved));
    let after = e.ochre.guide_get(&r).await.unwrap();
    assert_eq!(after.guide.unwrap().head_sha, head);
    assert_eq!(after.current_head_sha.as_deref(), Some(moved.as_str()));
}

#[tokio::test]
async fn a_failed_run_says_why_and_a_text_generator_is_refused() {
    let (e, r, _) = prepared().await;
    turn_on(&e);
    // Claude Code switched off: the reading agent is missing, as T3 words it.
    let mut settings = e.ochre.settings();
    claude_settings(&mut settings).enabled = false;
    e.ochre.update_settings(settings).unwrap();
    e.ochre.guide_generate(&r).await.unwrap();
    let failed = finish(&e, &r).await;
    match failed.run {
        Some(Run::Failed { detail, .. }) => {
            assert!(
                detail.contains("need a coding agent that can read the checkout"),
                "{detail}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(failed.guide.is_none());
}

#[tokio::test]
async fn the_tools_start_and_read_guides_for_a_named_pull_request() {
    let (e, _r, head) = prepared().await;
    turn_on(&e);
    let started = e
        .ochre
        .pr_guides_write(
            &e.scope,
            &[
                TargetInput {
                    number: Some(1),
                    ..Default::default()
                },
                TargetInput {
                    number: Some(99),
                    ..Default::default()
                },
            ],
        )
        .await
        .unwrap();
    assert_eq!(started["guides"][0]["outcome"], "started", "{started}");
    assert_eq!(started["guides"][0]["url"], "https://github.com/o/r/pull/1");
    assert_eq!(started["guides"][1]["outcome"], "failed");
    let r = PageRef {
        project_id: e.project.clone(),
        host: "github.com".into(),
        repository: "o/r".into(),
        number: 1,
    };
    finish(&e, &r).await;
    let read = e
        .ochre
        .pr_guide_read(
            &e.scope,
            &TargetInput {
                number: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(read["stale"], false);
    assert_eq!(read["current_head_sha"], head);
    assert_eq!(read["guide"]["headSha"], head);
    assert!(read["run"].is_null());
}

#[tokio::test]
async fn codex_can_write_a_guide_in_its_read_only_sandbox() {
    let (e, r, head) = prepared().await;
    turn_on(&e);
    let script = e.home.join("codex-guide.json");
    std::fs::write(
        &script,
        json!({ "stops": [{
            "title": "The feature file", "summary": "Adds a file.",
            "attention": { "kind": "product", "note": "Name?" },
            "excerpts": [{ "path": "feature.txt", "side": "new", "start": 1, "end": 1, "caption": "x" }],
            "files": [], "notes": [], "questions": [],
        }] })
        .to_string(),
    )
    .unwrap();
    let log = e.home.join("codex.log");
    let mut settings = e.ochre.settings();
    let mut codex = ochre_engine::settings::ProviderSettings::default_for(ProviderKind::Codex);
    codex.enabled = true;
    codex.binary = Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-codex")));
    codex.env.insert(
        "OCHRE_FAKE_CODEX_EXEC".into(),
        script.to_string_lossy().into_owned(),
    );
    codex.env.insert(
        "OCHRE_FAKE_CODEX_LOG".into(),
        log.to_string_lossy().into_owned(),
    );
    codex.env.insert(
        "OCHRE_FAKE_CODEX_MCP_LIST".into(),
        r#"[{"name":"docs","enabled":true},{"name":"off","enabled":false}]"#.into(),
    );
    settings.providers.insert(ProviderKind::Codex, codex);
    settings.source_control.review_guide_provider = ProviderKind::Codex;
    settings.source_control.review_guide_model = Some("gpt-fake".into());
    e.ochre.update_settings(settings).unwrap();
    e.ochre.guide_generate(&r).await.unwrap();
    let done = finish(&e, &r).await;
    assert!(done.run.is_none(), "{done:?}");
    let guide = done.guide.expect("stored");
    assert_eq!(
        (guide.head_sha.as_str(), guide.model.as_str()),
        (head.as_str(), "gpt-fake")
    );
    assert_eq!(guide.stops.len(), 1);
    let logged = std::fs::read_to_string(&log).unwrap();
    let exec = logged
        .lines()
        .find(|l| l.starts_with("argv exec"))
        .expect("codex exec ran");
    assert!(exec.contains("-s read-only"), "{exec}");
    assert!(exec.contains("--ephemeral"), "{exec}");
    assert!(exec.contains("--model gpt-fake"), "{exec}");
    // The user's enabled MCP server is switched off for the run, the disabled one left alone.
    assert!(exec.contains("mcp_servers.docs.enabled=false"), "{exec}");
    assert!(!exec.contains("mcp_servers.off"), "{exec}");
    assert!(logged.contains("<pr_title>Add feature</pr_title>"));
}
