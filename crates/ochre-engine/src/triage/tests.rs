use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;

fn trace(home: &Path) -> crate::trace::TraceConfig {
    crate::trace::TraceConfig::from_lookup(home, |_| None)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read")
}

#[test]
fn the_context_names_ochres_own_paths() {
    let home = tempfile::tempdir().expect("home");
    let session = write_session(
        home.path(),
        &trace(home.path()),
        Entry::Cli {
            cli_version: "0.1.0".into(),
            launched_as: "ochre triage".into(),
        },
        "not running (no endpoint.json; Ochre may never have started here)".into(),
        None,
    )
    .expect("session");
    let context = read(&session.context_file);
    let h = std::path::absolute(home.path()).expect("abs");
    for (label, path) in [
        ("Data dir (OCHRE_HOME)", h.clone()),
        ("Settings", h.join("settings.json")),
        ("Logs dir", h.join("logs")),
        ("Terminal logs", h.join("logs").join("terminals")),
        ("Source cache dir (clone the repo here)", h.join("source")),
    ] {
        assert!(
            context.contains(&format!("- {label}: {}\n", path.display())),
            "{label}\n{context}"
        );
    }
    for path in [
        h.join("ochre.sqlite"),
        h.join("logs").join("server-child.log"),
        h.join("logs").join("server.trace.ndjson"),
    ] {
        assert!(context.contains(&path.display().to_string()), "{path:?}");
    }
    assert!(context.contains(&format!(
        "- Secrets dir (NEVER read this): {}\n",
        h.join("secrets").display()
    )));
    assert!(context.contains("(holds a bearer token; NEVER read this)"));
    assert!(context.contains("- Triage CLI version: 0.1.0 ("));
    assert!(context.contains("- CLI launched as: ochre triage"));
    assert!(context.contains("- Repo: https://github.com/lasatre/ochre"));
    assert!(context.contains("- OS: "));
    assert!(!context.contains("runs inside Ochre"));
    // The session folder is named after the time, with no `:` or `.`.
    let name = session.dir.file_name().expect("name").to_string_lossy();
    assert!(!name.contains([':', '.']), "{name}");
    assert_eq!(
        session.prompt_file.file_name().expect("n"),
        PROMPT_FILE_NAME
    );
    let seed = read(&session.prompt_file);
    assert!(seed.contains(&session.context_file.display().to_string()));
    assert!(seed.contains("with `ochre triage`"));
    assert!(seed.ends_with(&playbook()));
}

#[test]
fn the_in_app_context_warns_the_agent_off_its_owner() {
    let context = build_context(&ContextInput {
        generated_at: "2026-12-03T10:00:00.000Z".into(),
        entry: Entry::App {
            client: "Ochre desktop version 0.1.0 on windows".into(),
        },
        os: "windows x86_64".into(),
        owner: "running (pid 42, version 0.1.0); this session runs inside it".into(),
        source_clone: Some(SourceClone::Cloning {
            directory: PathBuf::from("/h/source/abc123"),
            git_ref: "v0.1.0".into(),
            commit: "abc123".into(),
            version: "0.1.0".into(),
        }),
        paths: TriagePaths::of(Path::new("/h"), &trace(Path::new("/h"))),
    });
    assert!(!context.contains("Triage CLI version"));
    assert!(context.contains("- Started from: Ochre desktop version 0.1.0 on windows ("));
    assert!(context.contains("## This session runs inside Ochre"));
    assert!(context.contains("read it, never lock it"));
    assert!(context.contains("abc123  (v0.1.0, commit abc123)"));
    assert!(context.contains("Wait for it instead of"));
}

#[test]
fn the_playbook_mirror_is_byte_identical() {
    // Older releases fetch the repository playbook.
    let mirror = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/triage/PLAYBOOK.md");
    assert_eq!(playbook(), read(&mirror));
    assert!(!playbook().contains("<<REPO>>"));
    assert!(playbook().contains("https://github.com/lasatre/ochre"));
}

#[test]
fn the_repository_is_named_once() {
    for (name, source) in [
        ("context.rs", include_str!("context.rs")),
        ("service.rs", include_str!("service.rs")),
        ("session.rs", include_str!("session.rs")),
        ("cli.rs", include_str!("cli.rs")),
        ("playbook.rs", include_str!("playbook.rs")),
    ] {
        assert!(!source.contains("lasatre"), "{name} names the repository");
    }
    assert_eq!(repository_url(), "https://github.com/lasatre/ochre");
}

#[test]
fn the_issue_template_matches_the_playbooks_fields() {
    let template = read(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/ISSUE_TEMPLATE/via-triage.yml"),
    );
    assert!(template.contains("name: Triage report"));
    assert!(template.contains("- via-triage"));
    for id in [
        "what-happened",
        "diagnosis",
        "steps",
        "version",
        "environment",
        "evidence",
        "related",
        "workaround",
        "agent",
    ] {
        assert!(template.contains(&format!("id: {id}\n")), "{id}");
        assert!(playbook().contains(&format!("`{id}`")), "{id}");
    }
}

#[test]
fn the_launch_prompt_is_one_argv_safe_line() {
    let launch = build_launch_prompt(Path::new(r"C:\Users\a b\ochre\triage\x\triage-playbook.md"));
    assert!(!launch.contains('\n'));
    assert!(launch.contains(r"C:\Users\a b\ochre\triage\x\triage-playbook.md"));
    assert!(launch.len() < 1_000);
}

#[test]
fn the_app_prompt_is_a_file_chip_and_a_space() {
    assert_eq!(
        build_app_prompt(Path::new("/home/a b/triage/x/triage-playbook.md")),
        "Read [triage-playbook.md](/home/a%20b/triage/x/triage-playbook.md) and follow it. "
    );
    // A Windows path: drive paths get no `./`, backslashes are encoded, the label is the file name.
    assert_eq!(
        composer_file_link(r"C:\Users\a\triage\x\triage-playbook.md"),
        "[triage-playbook.md](C:%5CUsers%5Ca%5Ctriage%5Cx%5Ctriage-playbook.md)"
    );
    assert_eq!(
        composer_file_link("/h/my notes_[1].md"),
        r"[my notes\_&#91;1&#93;.md](/h/my%20notes_%5B1%5D.md)"
    );
    assert_eq!(
        composer_file_link("src/a#b(c).rs"),
        "[a#b(c).rs](src/a%23b%28c%29.rs)"
    );
    assert_eq!(composer_file_link("c:x.md"), "[c:x.md](./c:x.md)");
}

#[test]
fn a_release_tag_wins_annotated_or_lightweight() {
    let annotated = "aaa\trefs/tags/v0.1.0\nbbb\trefs/tags/v0.1.0^{}\nccc\trefs/heads/main\n";
    assert_eq!(
        pick_source_ref(annotated, "0.1.0"),
        Some(Source {
            git_ref: "v0.1.0".into(),
            commit: "bbb".into()
        })
    );
    let lightweight = "ddd\trefs/tags/v0.1.0\nccc\trefs/heads/main\n";
    assert_eq!(
        pick_source_ref(lightweight, "0.1.0").map(|s| s.commit),
        Some("ddd".into())
    );
}

#[test]
fn a_build_with_no_tag_falls_back_to_main() {
    let listed = "ccc\trefs/heads/main\nzzz\trefs/tags/v0.2.0\n";
    assert_eq!(
        pick_source_ref(listed, "0.1.0"),
        Some(Source {
            git_ref: "main".into(),
            commit: "ccc".into()
        })
    );
    assert_eq!(pick_source_ref("", "0.1.0"), None);
    assert_eq!(pick_source_ref("zzz\trefs/tags/v0.2.0\n", "0.1.0"), None);
}

// A local repository standing in for GitHub: nothing here touches the network.
struct Remote {
    _dir: tempfile::TempDir,
    url: String,
    commit: String,
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn remote(tag: Option<&str>) -> Remote {
    let dir = tempfile::tempdir().expect("remote");
    let bare = dir.path().join("remote.git");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&bare).expect("bare dir");
    std::fs::create_dir_all(&work).expect("work dir");
    git(
        &bare,
        &["init", "--bare", "--quiet", "--initial-branch=main"],
    );
    git(&bare, &["config", "uploadpack.allowFilter", "true"]);
    git(&bare, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    git(&work, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(work.join("README.md"), "hello").expect("file");
    git(&work, &["add", "."]);
    git(&work, &["commit", "--quiet", "-m", "one"]);
    if let Some(tag) = tag {
        git(&work, &["tag", "-a", tag, "-m", tag]);
    }
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let path = bare.display().to_string().replace('\\', "/");
    let url = format!("file:///{}", path.trim_start_matches('/'));
    git(&work, &["push", "--quiet", &url, "main", "--tags"]);
    Remote {
        _dir: dir,
        url,
        commit,
    }
}

fn client() -> TriageClient {
    TriageClient {
        label: Some("Ochre desktop".into()),
        app_version: Some("0.1.0".into()),
        os: Some("windows".into()),
    }
}

#[test]
fn a_tagged_build_clones_its_tag_into_a_commit_folder() {
    let remote = remote(Some("v9.9.9"));
    let home = tempfile::tempdir().expect("home");
    let service = TriageService::new(home.path(), &remote.url, "9.9.9");
    let prompt = service.prepare(&client()).expect("prepare");
    service.wait_for_clones();

    let clone = home.path().join("source").join(&remote.commit);
    assert_eq!(read(&clone.join("README.md")), "hello");
    assert!(clone.join(".git").exists());
    // Staged beside the cache and renamed in: nothing is left over.
    let staging = home.path().join("source-staging");
    assert_eq!(std::fs::read_dir(&staging).map_or(0, Iterator::count), 0);

    let context = read(&prompt.session.context_file);
    assert!(context.contains("Ochre is cloning the source for its own version (9.9.9)"));
    assert!(context.contains(&format!("(v9.9.9, commit {})", remote.commit)));
    assert!(context.contains("- Started from: Ochre desktop version 0.1.0 on windows ("));
    assert!(prompt.prompt.starts_with("Read [triage-playbook.md]("));
    assert!(prompt.prompt.ends_with(") and follow it. "));
    // A release tag never moves, so it is remembered.
    assert_eq!(
        service
            .release
            .lock()
            .expect("lock")
            .as_ref()
            .map(|s| s.commit.clone()),
        Some(remote.commit.clone())
    );

    // The next session finds the finished clone.
    let again = service.prepare(&client()).expect("prepare");
    let context = read(&again.session.context_file);
    assert!(
        context.contains("Ochre cloned the source for its own version (9.9.9)"),
        "{context}"
    );
    assert!(!context.contains("Wait for it"));
}

#[test]
fn a_build_with_no_tag_clones_main_and_does_not_remember_it() {
    let remote = remote(None);
    let home = tempfile::tempdir().expect("home");
    let service = TriageService::new(home.path(), &remote.url, "0.0.1");
    let prompt = service.prepare(&client()).expect("prepare");
    service.wait_for_clones();

    assert!(
        home.path()
            .join("source")
            .join(&remote.commit)
            .join("README.md")
            .exists()
    );
    let context = read(&prompt.session.context_file);
    assert!(context.contains("main, since its version (0.0.1) has no release tag"));
    assert!(service.release.lock().expect("lock").is_none());
}

#[test]
fn an_unreachable_repository_does_not_block_triage() {
    let home = tempfile::tempdir().expect("home");
    let missing = home.path().join("nowhere.git").display().to_string();
    let service = TriageService::new(home.path(), missing, "0.1.0");
    let prompt = service.prepare(&client()).expect("prepare");
    service.wait_for_clones();

    let context = read(&prompt.session.context_file);
    assert!(
        context.contains("Ochre could not clone the source for its version (0.1.0): "),
        "{context}"
    );
    assert!(context.contains("Clone it as step 4 describes."));
    assert!(prompt.session.prompt_file.exists());
    assert!(service.release.lock().expect("lock").is_none());
    assert_eq!(
        std::fs::read_dir(home.path().join("source")).map_or(0, Iterator::count),
        0
    );
}

#[test]
fn a_half_made_clone_folder_is_reported_not_trusted() {
    let remote = remote(Some("v1.2.3"));
    let home = tempfile::tempdir().expect("home");
    std::fs::create_dir_all(home.path().join("source").join(&remote.commit)).expect("dir");
    let service = TriageService::new(home.path(), &remote.url, "1.2.3");
    let prompt = service.prepare(&client()).expect("prepare");
    service.wait_for_clones();
    let context = read(&prompt.session.context_file);
    assert!(
        context.contains("is not a complete checkout of"),
        "{context}"
    );
}

#[test]
fn the_session_dir_is_unwritable_reports_the_triage_error() {
    let home = tempfile::tempdir().expect("home");
    // `triage` is a file, so the session folder cannot be made.
    std::fs::write(home.path().join("triage"), "x").expect("file");
    let service = TriageService::new(home.path(), "file:///nowhere", "0.1.0");
    let err = service.prepare(&client()).expect_err("fails");
    assert_eq!(err.to_string(), "Could not write the triage session files.");
}

#[test]
fn the_owner_is_described_without_asking_it() {
    let home = tempfile::tempdir().expect("home");
    assert!(describe_owner(home.path()).starts_with("not running (no endpoint.json"));
    std::fs::write(
        home.path().join("endpoint.json"),
        r#"{"port":4000,"token":"secret","pid":4294967290}"#,
    )
    .expect("file");
    let text = describe_owner(home.path());
    assert!(
        text.contains("state file is stale: pid 4294967290"),
        "{text}"
    );
    assert!(!text.contains("secret"));
    std::fs::write(
        home.path().join("endpoint.json"),
        format!(
            r#"{{"port":4000,"token":"x","pid":{}}}"#,
            std::process::id()
        ),
    )
    .expect("file");
    let text = describe_owner(home.path());
    assert!(text.starts_with(&format!(
        "running (pid {}, http://127.0.0.1:4000/mcp",
        std::process::id()
    )));
}

fn fake(id: &str) -> Installed {
    let agent = AGENTS.iter().find(|a| a.id == id).expect("agent");
    Installed {
        agent,
        path: PathBuf::from(format!("/bin/{}", agent.command)),
    }
}

struct Run {
    code: Result<i32, CliError>,
    out: String,
    launches: Vec<Launch>,
    home: tempfile::TempDir,
}

fn run(
    installed: &[Installed],
    tty: bool,
    answers: &str,
    agent: Option<&str>,
    model: Option<&str>,
    exit: i32,
) -> Run {
    let home = tempfile::tempdir().expect("home");
    let options = CliOptions {
        home: home.path().to_owned(),
        agent: agent.map(str::to_owned),
        model: model.map(str::to_owned),
        cli_version: "0.1.0".into(),
        launched_as: "ochre triage".into(),
    };
    let mut out = Vec::new();
    let mut launches = Vec::new();
    let code = run_cli(
        &options,
        installed,
        tty,
        &mut Cursor::new(answers.as_bytes().to_vec()),
        &mut out,
        &mut |launch| {
            launches.push(launch.clone());
            Ok(exit)
        },
        &|name| match name {
            "HOME" => Some("/home/u".to_owned()),
            _ => None,
        },
    );
    Run {
        code,
        out: String::from_utf8(out).expect("utf8"),
        launches,
        home,
    }
}

#[test]
fn one_installed_agent_runs_without_asking() {
    let r = run(&[fake("claude")], false, "", None, Some("sonnet"), 0);
    assert_eq!(r.code.expect("ok"), 0);
    assert_eq!(
        r.out,
        "Starting Claude Code. It will ask what went wrong.\n\n"
    );
    let launch = &r.launches[0];
    assert_eq!(launch.program, PathBuf::from("/bin/claude"));
    assert_eq!(launch.args[0], "--model");
    assert_eq!(launch.args[1], "sonnet");
    let prompt = launch.args[2].to_string_lossy();
    assert!(prompt.starts_with("Read the file \""), "{prompt}");
    assert!(prompt.contains(PROMPT_FILE_NAME));
    assert_eq!(launch.args.len(), 3);
    // The agent starts in the session folder, which holds both files.
    assert!(launch.cwd.join("context.md").exists());
    assert!(
        launch
            .cwd
            .starts_with(std::path::absolute(r.home.path()).expect("abs"))
    );
    // No owner was started: only the session folder was made.
    assert!(!r.home.path().join("endpoint.json").exists());
}

#[test]
fn opencode_and_antigravity_pass_their_prompt_flag() {
    let r = run(&[fake("opencode")], false, "", None, None, 0);
    r.code.expect("ok");
    assert_eq!(r.launches[0].args[0], "--prompt");
    assert_eq!(r.launches[0].args.len(), 2);
    let r = run(&[fake("antigravity")], false, "", None, Some("m"), 0);
    r.code.expect("ok");
    let args: Vec<_> = r.launches[0]
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(&args[..3], ["--model", "m", "--prompt-interactive"]);
    let r = run(&[fake("opencode")], false, "", None, Some("m"), 0);
    assert_eq!(
        r.code.expect_err("no model flag").to_string(),
        "`opencode` does not take --model here; choose the model inside it."
    );
    assert!(r.launches.is_empty());
}

#[test]
fn several_agents_without_a_terminal_need_the_agent_flag() {
    let both = [fake("claude"), fake("opencode")];
    let r = run(&both, false, "", None, None, 0);
    assert_eq!(
        r.code.expect_err("choice").to_string(),
        "Multiple supported agent CLIs are installed and there is no terminal to ask which to use. Re-run with --agent claude, --agent codex, --agent opencode, or --agent antigravity."
    );
    assert!(r.launches.is_empty());
    // --agent settles it without asking.
    let r = run(&both, false, "", Some("opencode"), None, 0);
    r.code.expect("ok");
    assert_eq!(r.launches[0].program, PathBuf::from("/bin/opencode"));
}

#[test]
fn several_agents_with_a_terminal_get_a_menu() {
    let both = [fake("claude"), fake("opencode")];
    // A wrong answer asks again; a number or an id picks.
    let r = run(&both, true, "nope\n2\n", None, None, 0);
    r.code.expect("ok");
    assert_eq!(r.launches[0].program, PathBuf::from("/bin/opencode"));
    assert!(
        r.out
            .starts_with("Run triage with:\n  [1] Claude Code\n  [2] OpenCode\n> Run triage with:")
    );
    let r = run(&both, true, " Claude \n", None, None, 0);
    r.code.expect("ok");
    assert_eq!(r.launches[0].program, PathBuf::from("/bin/claude"));
    // Input that ends before an answer starts nothing.
    let r = run(&both, true, "", None, None, 0);
    assert_eq!(r.code.expect("ok"), 0);
    assert!(r.out.ends_with("\nNo agent started.\n"));
    assert!(r.launches.is_empty());
}

#[test]
fn a_requested_agent_that_is_missing_is_named() {
    let r = run(&[fake("claude")], true, "", Some("antigravity"), None, 0);
    assert_eq!(
        r.code.expect_err("missing").to_string(),
        "`agy` is not installed or was not found on PATH."
    );
    let r = run(&[], true, "", Some("claude"), None, 0);
    assert_eq!(
        r.code.expect_err("missing").to_string(),
        "`claude` is not installed or was not found on PATH."
    );
}

#[test]
fn with_no_agent_the_files_are_printed_for_a_manual_run() {
    let r = run(&[], true, "", None, None, 0);
    assert_eq!(r.code.expect("ok"), 0);
    assert!(r.launches.is_empty());
    assert!(r.out.starts_with(
        "No supported agent CLI (claude, codex, opencode, agy) was found on this machine.\n\nThe triage prompt and machine context were written to:\n  "
    ));
    assert!(r.out.contains(PROMPT_FILE_NAME));
    assert!(r.out.contains("context.md"));
    assert!(
        r.out
            .ends_with("\nPaste the prompt file into any coding agent to run triage by hand.\n")
    );
}

#[test]
fn a_failed_agent_gets_retry_guidance() {
    let r = run(&[fake("claude")], true, "", None, None, 3);
    assert_eq!(r.code.expect("code"), 3);
    assert!(r.out.contains("\nClaude Code exited with code 3.\n"));
    assert!(r.out.contains(&format!(
        "Claude Code keeps its state in {}.",
        Path::new("/home/u").join(".claude").display()
    )));
    assert!(r.out.contains(
        "If that drive is out of space, free some up or set CLAUDE_CONFIG_DIR to a folder on another drive."
    ));
    assert!(r.out.contains(
        "To retry, start `claude` yourself with any flags it suggested, or use any coding agent, and give it this prompt:\nRead the file \""
    ));
}

#[test]
fn codex_takes_the_prompt_as_its_argument_and_its_model_flag() {
    let r = run(&[fake("codex")], false, "", None, Some("m"), 0);
    r.code.expect("ok");
    let args: Vec<_> = r.launches[0]
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(&args[..2], ["--model", "m"]);
    assert_eq!(args.len(), 3);
}
