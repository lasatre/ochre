//! What a pull request is made of: the repository's template, and a push of the branch that was
//! checked out when it started.

use std::fs;
use std::path::Path;
use std::process::Command;

use ochre_git::vcs;

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().expect("temp");
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);
    git(p, &["config", "user.email", "o@example.com"]);
    git(p, &["config", "user.name", "O"]);
    fs::write(p.join("a.txt"), "a").expect("write");
    for (path, text) in files {
        let path = p.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, text).expect("write");
    }
    git(p, &["add", "-A"]);
    git(p, &["commit", "-q", "-m", "one"]);
    dir
}

#[test]
fn an_empty_template_does_not_hide_the_next_one() {
    let r = repo(&[
        (".github/pull_request_template.md", "\n"),
        ("docs/pull_request_template.md", "Docs one\n"),
    ]);
    assert_eq!(
        vcs::pr_template(r.path(), "main").as_deref(),
        Some("Docs one\n")
    );
}

#[test]
fn templates_are_found_in_folders_of_any_case() {
    let r = repo(&[(".GitHub/Pull_Request_Template/Feature.MD", "Feature\n")]);
    assert_eq!(
        vcs::pr_template(r.path(), "main").as_deref(),
        Some("Feature\n")
    );
}

#[test]
fn a_large_repository_still_has_its_template() {
    let r = repo(&[("docs/pull_request_template.md", "Docs one\n")]);
    // 1,000 paths of 150 bytes, straight into the index.
    let blob = git(r.path(), &["hash-object", "-w", "a.txt"]);
    let dir = "d".repeat(140);
    let index: String = (0..1000)
        .map(|n| format!("100644 {blob}\t{dir}/{n:05}\n"))
        .collect();
    let list = r.path().join(".git/list");
    fs::write(&list, index).expect("write");
    let ok = Command::new("git")
        .current_dir(r.path())
        .args(["update-index", "--index-info"])
        .stdin(fs::File::open(&list).expect("open"))
        .status()
        .expect("git runs")
        .success();
    assert!(ok);
    git(r.path(), &["commit", "-q", "-m", "many"]);
    assert_eq!(
        vcs::pr_template(r.path(), "main").as_deref(),
        Some("Docs one\n")
    );
}

/// Git asks an fsmonitor hook while it reads the status, which is when this checkout moves.
#[test]
fn a_push_sends_the_branch_it_started_on() {
    let r = repo(&[]);
    let p = r.path();
    let bare = tempfile::TempDir::new().expect("temp");
    git(bare.path(), &["init", "-q", "--bare"]);
    git(
        p,
        &[
            "remote",
            "add",
            "origin",
            bare.path().to_str().expect("path"),
        ],
    );
    git(p, &["branch", "other"]);
    git(p, &["checkout", "-q", "-b", "feature"]);
    vcs::push(p).expect("first push");
    git(p, &["commit", "-q", "--allow-empty", "-m", "feature work"]);
    let feature = git(p, &["rev-parse", "feature"]);
    let hook = p.join(".git/hooks/moves");
    ochre_testdir::write_script(
        &hook,
        "#!/bin/sh\ngit symbolic-ref HEAD refs/heads/other\nprintf '/\\0'\n",
    )
    .expect("hook");
    git(p, &["config", "core.fsmonitor", ".git/hooks/moves"]);
    let pushed = vcs::push(p);
    assert_eq!(git(p, &["symbolic-ref", "--short", "HEAD"]), "other");
    let on_remote = git(bare.path(), &["rev-parse", "feature"]);
    match pushed {
        Ok(_) => assert_eq!(on_remote, feature),
        Err(e) => panic!("{e}"),
    }
}

/// T3 #63198: a head landed by a merge commit is in the base branch, so its merge base is itself.
/// The guide measures from the base branch as it was before the pull request landed.
#[test]
fn a_merged_pull_request_is_measured_from_before_it_landed() {
    let origin = repo(&[]);
    let p = origin.path();
    git(p, &["checkout", "-q", "-b", "feature"]);
    fs::write(p.join("feature.txt"), "f").expect("write");
    git(p, &["add", "-A"]);
    git(p, &["commit", "-q", "-m", "feature"]);
    let head = git(p, &["rev-parse", "HEAD"]);
    git(p, &["update-ref", "refs/pull/1/head", &head]);
    // A second request on top of it, which lands both at once.
    git(p, &["checkout", "-q", "-b", "upper"]);
    fs::write(p.join("upper.txt"), "u").expect("write");
    git(p, &["add", "-A"]);
    git(p, &["commit", "-q", "-m", "upper"]);
    git(p, &["checkout", "-q", "main"]);
    fs::write(p.join("a.txt"), "main moved").expect("write");
    git(p, &["commit", "-q", "-a", "-m", "two"]);
    for (branch, merged) in [("feature", true), ("upper", true), ("feature", false)] {
        git(p, &["checkout", "-q", "-B", "landing", "main"]);
        git(p, &["merge", "-q", "--no-ff", "-m", "land it", branch]);
        fs::write(p.join("later.txt"), "l").expect("write");
        git(p, &["add", "-A"]);
        git(p, &["commit", "-q", "-m", "later"]);
        let clones = tempfile::TempDir::new().expect("temp");
        let at = clones.path().join("clone");
        git(
            clones.path(),
            &["clone", "-q", &p.to_string_lossy(), &at.to_string_lossy()],
        );
        let checkout = vcs::review_checkout(
            &at,
            "origin",
            "landing",
            1,
            "refs/pull/1/head",
            &head,
            &clones.path().join("scratch"),
            "run",
            merged,
        )
        .expect("checkout");
        let (names, _) = vcs::review_change(&checkout.path, &checkout.base_commit).expect("change");
        let expected = if merged { "feature.txt\0" } else { "" };
        assert_eq!(names, expected, "{branch}");
    }
}
