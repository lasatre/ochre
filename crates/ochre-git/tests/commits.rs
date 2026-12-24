//! What a commit leaves in the index, and what its message is written from.

use std::fs;
use std::path::Path;
use std::process::Command;

use ochre_git::vcs::{CommitOutcome, commit, commit_context, default_branch, local_status};

fn out(cwd: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().expect("ok");
    let p = dir.path();
    out(p, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.email", "o@example.com"),
        ("user.name", "O"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
    ] {
        out(p, &["config", key, value]);
    }
    dir
}

fn write(p: &Path, name: &str, text: &str) {
    let path = p.join(name);
    fs::create_dir_all(path.parent().expect("ok")).expect("ok");
    fs::write(path, text).expect("ok");
}

fn seeded(files: &[&str]) -> tempfile::TempDir {
    let dir = repo();
    for f in files {
        write(dir.path(), f, "one\n");
    }
    out(dir.path(), &["add", "-A"]);
    out(dir.path(), &["commit", "-q", "-m", "one"]);
    dir
}

fn status(p: &Path) -> String {
    out(p, &["status", "--porcelain", "--untracked-files=all"])
}

fn commit_files(p: &Path, files: Option<&[&str]>) -> Result<CommitOutcome, String> {
    let files: Option<Vec<String>> = files.map(|f| f.iter().map(|x| (*x).to_owned()).collect());
    commit(p, None, "two", "", files.as_deref(), &mut |_| {}).map_err(|e| e.0)
}

fn committed(p: &Path) -> Vec<String> {
    out(p, &["show", "--format=", "--name-only", "HEAD"])
        .lines()
        .map(str::to_owned)
        .collect()
}

fn hook(p: &Path, name: &str, body: &str) {
    let path = p.join(".git/hooks").join(name);
    fs::create_dir_all(path.parent().expect("ok")).expect("ok");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("ok");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("ok");
    }
}

/// T3 #47526.
#[test]
fn nothing_is_committed_when_the_checkout_moves_while_staging() {
    let dir = seeded(&["a"]);
    let p = dir.path();
    out(p, &["branch", "feature"]);
    out(p, &["config", "core.hooksPath", ".git/hooks"]);
    write(p, "a", "two\n");
    write(p, "notes.txt", "notes\n");
    // Switches once staging writes the real index, as a checkout in a terminal would.
    hook(
        p,
        "post-index-change",
        "[ -z \"$GIT_INDEX_FILE\" ] || exit 0\ngit diff --cached --quiet -- notes.txt && exit 0\nrm .git/hooks/post-index-change\ngit switch --quiet feature",
    );
    let files = ["notes.txt".to_owned()];
    let error = commit(p, Some("main"), "two", "", Some(&files), &mut |_| {}).expect_err("refused");
    assert!(
        error.0.contains("main is no longer checked out"),
        "{error:?}"
    );
    assert_eq!(out(p, &["branch", "--show-current"]).trim(), "feature");
    assert_eq!(out(p, &["log", "--all", "--format=%s"]), "one\n");
    assert_eq!(status(p), " M a\n?? notes.txt\n");
    // On the branch it names, it commits.
    let made = commit(p, Some("feature"), "two", "", Some(&files), &mut |_| {});
    assert!(matches!(made, Ok(CommitOutcome::Created { .. })));
}

/// T3 #47294.
#[test]
fn committing_selected_files_leaves_the_rest_staged() {
    let dir = seeded(&["a", "b", "gone"]);
    let p = dir.path();
    write(p, "a", "two\n");
    write(p, "b", "staged\n");
    write(p, "new", "staged\n");
    out(p, &["add", "b", "new"]);
    out(p, &["rm", "-q", "gone"]);
    write(p, "b", "and more\n");
    assert!(matches!(
        commit_files(p, Some(&["a"])),
        Ok(CommitOutcome::Created { .. })
    ));
    assert_eq!(committed(p), ["a"]);
    assert_eq!(status(p), "MM b\nD  gone\nA  new\n");
}

#[test]
fn a_staged_deletion_and_an_empty_repository_commit() {
    let dir = seeded(&["a", "gone"]);
    let p = dir.path();
    out(p, &["rm", "-q", "gone"]);
    assert!(commit_files(p, Some(&["gone"])).is_ok());
    assert_eq!(committed(p), ["gone"]);
    assert_eq!(status(p), "");

    let dir = repo();
    let p = dir.path();
    write(p, "a", "one\n");
    write(p, "b", "one\n");
    out(p, &["add", "b"]);
    assert!(commit_files(p, Some(&["a"])).is_ok());
    assert_eq!(committed(p), ["a"]);
    assert_eq!(status(p), "A  b\n");
}

/// A selection without changes says so, whatever else is staged.
#[test]
fn an_unchanged_selection_is_nothing_to_commit() {
    let dir = seeded(&["a", "b"]);
    let p = dir.path();
    write(p, "b", "staged\n");
    out(p, &["add", "b"]);
    assert_eq!(
        commit_files(p, Some(&["a"])),
        Ok(CommitOutcome::NothingToCommit)
    );
    assert_eq!(status(p), "M  b\n");
}

/// T3 #48959 and #50993: a refused commit gives back what was staged.
#[test]
fn a_commit_refused_by_a_hook_leaves_the_index_as_it_was() {
    let dir = seeded(&["a", "b", "c"]);
    let p = dir.path();
    hook(p, "pre-commit", "echo no >&2\nexit 1");
    write(p, "a", "staged\n");
    write(p, "c", "changed\n");
    out(p, &["add", "a"]);
    write(p, "a", "staged and more\n");
    write(p, "loose", "untracked\n");
    let before = (status(p), out(p, &["diff", "--cached"]));
    for files in [None, Some(&["c", "loose"][..]), Some(&["a"][..])] {
        let error = commit_files(p, files).expect_err("the hook refuses");
        assert!(error.contains("no"), "{error}");
        assert_eq!((status(p), out(p, &["diff", "--cached"])), before);
    }
    assert!(!p.join(".git/index.lock").exists());
    let left: Vec<_> = fs::read_dir(p.join(".git"))
        .expect("ok")
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("ochre-"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// Git unlocks the index while the hook runs: what is staged meanwhile stays.
#[test]
fn what_a_refusing_hook_staged_stays() {
    let dir = seeded(&["a", "b"]);
    let p = dir.path();
    write(p, "a", "changed\n");
    hook(p, "pre-commit", "echo hook > b\ngit add b\nexit 1");
    assert!(commit_files(p, None).is_err());
    assert_eq!(status(p), " M a\nM  b\n");
}

/// T3 #47412: `--only` commits from an index of the hook's own.
#[test]
fn a_hook_that_reformats_leaves_a_clean_checkout() {
    let dir = seeded(&["a", "b", "log"]);
    let p = dir.path();
    hook(
        p,
        "pre-commit",
        "echo formatted > a\necho extra > log\ngit add a log",
    );
    write(p, "a", "raw\n");
    write(p, "b", "staged\n");
    out(p, &["add", "b"]);
    assert!(commit_files(p, Some(&["a"])).is_ok());
    assert_eq!(out(p, &["show", "HEAD:a"]), "formatted\n");
    assert_eq!(committed(p), ["a", "log"]);
    assert_eq!(status(p), "M  b\n");
}

/// T3 #60875.
#[test]
fn a_force_added_ignored_file_is_committed() {
    for only_the_ignored in [true, false] {
        let dir = seeded(&["a"]);
        let p = dir.path();
        write(p, ".gitignore", "build/\n*.log\n");
        out(p, &["add", ".gitignore"]);
        out(p, &["commit", "-q", "-m", "ignore"]);
        write(p, "build/out", "x\n");
        write(p, "keep.log", "x\n");
        write(p, "a", "two\n");
        out(p, &["add", "-f", "build/out", "keep.log"]);
        write(p, "build/out", "newer\n");
        let files: &[&str] = if only_the_ignored {
            &["build/out"]
        } else {
            &["a", "build/out"]
        };
        let names: Vec<String> = files.iter().map(|f| (*f).to_owned()).collect();
        let (summary, _) = commit_context(p, Some(&names)).expect("context");
        assert!(summary.contains("build/out"), "{summary}");
        assert!(!summary.contains("keep.log"), "{summary}");
        commit_files(p, Some(files)).expect("commits");
        assert_eq!(committed(p), files);
        assert_eq!(out(p, &["show", "HEAD:build/out"]), "newer\n");
        assert!(status(p).ends_with("A  keep.log\n"), "{}", status(p));
    }
}

#[test]
fn a_rename_that_changes_only_case_commits_and_keeps_the_file() {
    let dir = seeded(&["File.txt", "b"]);
    let p = dir.path();
    out(p, &["mv", "File.txt", "file.txt"]);
    write(p, "file.txt", "changed\n");
    commit_files(p, None).expect("commits");
    assert_eq!(status(p), "");
    assert_eq!(
        fs::read_to_string(p.join("file.txt")).expect("ok"),
        "changed\n"
    );
    assert_eq!(out(p, &["ls-files"]), "b\nfile.txt\n");
}

/// A merge with a conflict in `name`, whose attributes are `attributes`.
fn conflicted(name: &str, attributes: &str) -> tempfile::TempDir {
    let dir = repo();
    let p = dir.path();
    write(p, ".gitattributes", attributes);
    write(p, name, "base\n");
    out(p, &["add", "-A"]);
    out(p, &["commit", "-q", "-m", "one"]);
    out(p, &["checkout", "-q", "-b", "other"]);
    write(p, name, "theirs\n");
    out(p, &["commit", "-qam", "theirs"]);
    out(p, &["checkout", "-q", "main"]);
    write(p, name, "ours\n");
    out(p, &["commit", "-qam", "ours"]);
    let merged = Command::new("git")
        .current_dir(p)
        .args(["merge", "-q", "other"])
        .output()
        .expect("git runs");
    assert!(!merged.status.success());
    dir
}

/// T3 #60591.
#[test]
fn conflict_markers_are_found_in_files_git_does_not_diff() {
    for attributes in ["", "*.lock -diff\n", "*.lock conflict-marker-size=10\n"] {
        let dir = conflicted("sub dir/ü.lock", attributes);
        let p = dir.path();
        let text = fs::read_to_string(p.join("sub dir/ü.lock")).expect("ok");
        assert!(text.contains("<<<<<<<"), "{text}");
        let error = commit_files(p, None).expect_err("markers");
        assert_eq!(
            error,
            "Cannot commit with unresolved merge conflicts in sub dir/ü.lock. Resolve them, then commit."
        );
        assert!(status(p).contains("UU"), "{}", status(p));
        // Resolved, with a line of equals signs that is only text.
        write(p, "sub dir/ü.lock", "Heading\n=======\n");
        commit_files(p, None).expect("resolved");
        assert_eq!(status(p), "");
    }
}

/// T3 #60504: `ignore=all` hides a submodule from diffs, not from the commit.
#[test]
fn a_submodule_update_reaches_the_commit_message() {
    let sub = seeded(&["s"]);
    let dir = seeded(&["a"]);
    let p = dir.path();
    let url = sub.path().to_string_lossy().replace('\\', "/");
    out(
        p,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &url,
            "mod",
        ],
    );
    out(
        p,
        &["config", "-f", ".gitmodules", "submodule.mod.ignore", "all"],
    );
    out(p, &["add", "-A"]);
    out(p, &["commit", "-q", "-m", "sub"]);
    let m = p.join("mod");
    out(
        &m,
        &[
            "-c",
            "user.email=o@example.com",
            "-c",
            "user.name=O",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    );
    out(p, &["add", "-f", "mod"]);
    write(p, "a", "two\n");
    let (summary, patch) = commit_context(p, None).expect("context");
    assert!(summary.contains("mod"), "{summary}");
    assert!(patch.contains("Subproject commit"), "{patch}");
    // Alone it is a commit too.
    write(p, "a", "one\n");
    assert!(matches!(
        commit_files(p, None),
        Ok(CommitOutcome::Created { .. })
    ));
}

/// T3 #59239.
#[test]
fn a_branch_named_like_gits_marker_is_a_branch() {
    let dir = seeded(&["a"]);
    let p = dir.path();
    out(p, &["checkout", "-q", "-b", "(detached)"]);
    assert_eq!(
        local_status(p).expect("ok").ref_name.as_deref(),
        Some("(detached)")
    );
    out(p, &["checkout", "-q", "--detach"]);
    assert_eq!(local_status(p).expect("ok").ref_name, None);
}

/// T3 #45725 and #51625.
#[test]
fn a_fetch_follows_the_remotes_new_default_branch() {
    let remote = seeded(&["a"]);
    let dir = tempfile::TempDir::new().expect("ok");
    let p = dir.path().join("work");
    out(
        dir.path(),
        &["clone", "-q", &remote.path().to_string_lossy(), "work"],
    );
    assert_eq!(default_branch(&p).expect("ok").as_deref(), Some("main"));
    out(remote.path(), &["branch", "-m", "main", "trunk"]);
    out(&p, &["config", "remote.origin.followRemoteHEAD", "never"]);
    ochre_git::vcs::fetch_upstream(&p).expect("ok");
    assert_eq!(default_branch(&p).expect("ok").as_deref(), Some("main"));
    out(&p, &["config", "--unset", "remote.origin.followRemoteHEAD"]);
    ochre_git::vcs::fetch_upstream(&p).expect("ok");
    assert_eq!(default_branch(&p).expect("ok").as_deref(), Some("trunk"));
}

/// T3 #55479: another fetch in the checkout replaces `FETCH_HEAD` before it is read.
#[test]
fn a_pull_request_head_is_not_read_from_fetch_head() {
    let remote = seeded(&["a"]);
    let sha = out(remote.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    out(remote.path(), &["update-ref", "refs/pull/7/head", &sha]);
    let dir = seeded(&["b"]);
    let p = dir.path();
    let fetch_head = p.join(".git/FETCH_HEAD");
    fs::write(&fetch_head, "another fetch\n").expect("ok");
    let url = remote.path().to_string_lossy().into_owned();
    let found = ochre_git::vcs::fetch_pull_request_head(p, &url, 7).expect("fetched");
    assert_eq!(found, sha);
    assert_eq!(
        fs::read_to_string(&fetch_head).expect("ok"),
        "another fetch\n"
    );
    assert_eq!(out(p, &["for-each-ref", "refs/ochre"]), "");
}

/// T3 #53272: an indented first line is code in Markdown.
#[test]
fn a_message_body_keeps_the_indentation_of_its_first_line() {
    let dir = seeded(&["a"]);
    let p = dir.path();
    write(p, "a", "two\n");
    commit(
        p,
        None,
        "Subject",
        "\n  \n    code\n\nend\n\n",
        None,
        &mut |_| {},
    )
    .expect("commits");
    assert_eq!(
        out(p, &["log", "-1", "--format=%b"]).trim_end(),
        "    code\n\nend"
    );
}

/// T3 #63206: a generated pull request text sees the submodule update too, and the whole
/// repository from a subfolder, whatever the user's diff settings are.
#[test]
fn a_pull_requests_context_has_submodules_and_the_whole_repository() {
    let sub = seeded(&["s"]);
    let dir = seeded(&["a", "folder/b"]);
    let p = dir.path();
    let url = sub.path().to_string_lossy().replace('\\', "/");
    let allow = ["-c", "protocol.file.allow=always"];
    out(
        p,
        &[&allow[..], &["submodule", "add", "-q", &url, "mod"]].concat(),
    );
    out(
        p,
        &["config", "-f", ".gitmodules", "submodule.mod.ignore", "all"],
    );
    out(p, &["config", "diff.relative", "true"]);
    out(p, &["config", "diff.submodule", "log"]);
    out(p, &["add", "-A"]);
    out(p, &["commit", "-q", "-m", "sub"]);
    out(p, &["branch", "base"]);
    let m = p.join("mod");
    let who = ["-c", "user.email=o@example.com", "-c", "user.name=O"];
    out(
        &m,
        &[&who[..], &["commit", "-q", "--allow-empty", "-m", "x"]].concat(),
    );
    let head = out(&m, &["rev-parse", "HEAD"]).trim().to_owned();
    write(p, "a", "two\n");
    out(p, &["add", "-f", "a", "mod"]);
    out(p, &["commit", "-q", "-m", "update"]);
    let (_, stat, patch) = ochre_git::vcs::pr_context(&p.join("folder"), "base").expect("context");
    assert!(stat.contains("mod") && stat.contains("a "), "{stat}");
    assert!(
        patch.contains(&format!("+Subproject commit {head}")),
        "{patch}"
    );
    assert!(patch.contains("+two"), "{patch}");
}
