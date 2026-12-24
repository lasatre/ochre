//! The commit step of T3's source control actions (`GitVcsDriverCore.ts`): staging, the facts a
//! commit message is written from, and the commit itself. Only what the user selected changes in
//! the index, and a commit that is refused gives the index back as it was.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::process::{git, os_args};
use crate::vcs::{
    CommitEvent, CommitOutcome, Result, VcsError, git_dir_file, has_head, run, run_ok, run_traced,
    uuid_like,
};

/// Git commits the full index, including submodule updates `ignore=all` hides and paths outside
/// `cwd`.
pub(crate) const DIFF: [&str; 6] = [
    "-c",
    "diff.relative=false",
    "diff",
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=none",
];
/// `ls-files` takes no pathspecs on stdin; this stays well below Windows' command line limit.
const PATHSPEC_CHUNK: usize = 8_000;
/// How long putting the index back waits for another Git command to let go of it.
const INDEX_LOCK_WAIT: Duration = Duration::from_secs(3);

type Env<'a> = &'a [(&'static str, OsString)];

fn diff(cwd: &Path, args: &[&str], env: Env) -> Result<Vec<u8>> {
    let args = [&DIFF[..], args].concat();
    Ok(git(cwd, &os_args(&args), env, None, false)?.stdout)
}

fn nul_paths(raw: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(raw)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

fn pathspec(file: &str) -> String {
    format!(":(top,literal){file}")
}

fn literal_pathspecs<'a>(files: impl IntoIterator<Item = &'a String>) -> Vec<u8> {
    let mut out = Vec::new();
    for f in files {
        out.extend_from_slice(pathspec(f).as_bytes());
        out.push(0);
    }
    out
}

/// Runs `args` on `files`, which go in on stdin.
fn on_files(cwd: &Path, args: &[&str], files: Vec<u8>, env: Env) -> Result<()> {
    let mut args = args.to_vec();
    args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
    git(cwd, &os_args(&args), env, Some(files), false)?;
    Ok(())
}

/// Index records (`<mode> <id> <stage>\t<path>\0`) by path; a conflicted path has several.
fn entries_by_path(raw: &[u8]) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for record in nul_paths(raw) {
        if let Some((_, path)) = record.split_once('\t') {
            let entry = out.entry(path.to_owned()).or_default();
            entry.push_str(&record);
            entry.push('\0');
        }
    }
    out
}

fn operation_in_progress(cwd: &Path) -> Result<Option<&'static str>> {
    for (file, op) in [
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
        // All a conflicted `cherry-pick --no-commit` of several commits leaves.
        ("sequencer", "cherry-pick or revert"),
    ] {
        if git_dir_file(cwd, file)?.exists() {
            return Ok(Some(op));
        }
    }
    Ok(None)
}

/// Selected files that are staged although an ignore rule covers them (`git add -f`), with their
/// index records. Resetting drops them, and `add -A` then refuses them (T3 #60875).
fn staged_ignored(cwd: &Path, files: &[String], env: Env) -> Result<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    let mut rest = files;
    while !rest.is_empty() {
        let mut args: Vec<String> = [
            "ls-files",
            "--cached",
            "--ignored",
            "--exclude-standard",
            "--stage",
            "--full-name",
            "-z",
            "--",
        ]
        .map(String::from)
        .into();
        let mut length = 0;
        let mut taken = 0;
        for file in rest {
            let spec = pathspec(file);
            length += spec.len() + 1;
            if taken > 0 && length > PATHSPEC_CHUNK {
                break;
            }
            args.push(spec);
            taken += 1;
        }
        rest = &rest[taken..];
        let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
        let out = git(cwd, &args, env, None, false)?;
        // A conflicted path has other stages than 0 and is not a file someone added.
        found.extend(entries_by_path(&out.stdout).into_iter().filter(|(_, r)| {
            r.split_once('\t')
                .is_some_and(|(head, _)| head.ends_with(" 0"))
        }));
    }
    Ok(found)
}

/// Unmerged files that still hold conflict markers. `diff --check` skips what Git calls binary,
/// such as a lockfile marked `-diff`, so the lines added to "ours" are read as text; markers
/// "ours" already holds are content (T3 #60591).
fn files_with_markers(cwd: &Path, env: Env) -> Result<Vec<String>> {
    let unmerged = nul_paths(&diff(cwd, &["--name-only", "--diff-filter=U", "-z"], env)?);
    if unmerged.is_empty() {
        return Ok(unmerged);
    }
    // Attributes are looked up from the folder Git runs in; the paths start at the root.
    let root = PathBuf::from(run(cwd, &["rev-parse", "--show-toplevel"])?);
    let mut names = unmerged.join("\0").into_bytes();
    names.push(0);
    let attributes = git(
        &root,
        &os_args(&["check-attr", "-z", "--stdin", "conflict-marker-size"]),
        env,
        Some(names),
        false,
    )?;
    let attributes = String::from_utf8_lossy(&attributes.stdout).into_owned();
    let sizes: Vec<&str> = attributes.split('\0').skip(2).step_by(3).collect();
    let mut out = Vec::new();
    for (i, file) in unmerged.into_iter().enumerate() {
        let added = diff(
            cwd,
            &[
                "--ours",
                "--text",
                "--no-color",
                "--submodule=short",
                "--unified=0",
                "--output-indicator-new=~",
                "--",
                &pathspec(&file),
            ],
            env,
        )?;
        let size = sizes
            .get(i)
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(7);
        // A line of equals signs alone can be a heading's underline.
        let has = |marker: u8| {
            added.split(|b| *b == b'\n').any(|line| {
                let Some(line) = line.strip_prefix(b"~") else {
                    return false;
                };
                let run = line.iter().take_while(|b| **b == marker).count();
                run == size && line.get(run).is_none_or(|b| b" \t\r".contains(b))
            })
        };
        if has(b'<') && has(b'>') {
            out.push(file);
        }
    }
    Ok(out)
}

/// Stages what a commit takes (T3's `stageCommitChanges`): every change, or only `files`, which
/// leaves the rest of the index alone. With `env` it works on a scratch index, which ends up
/// with nothing but `files` staged.
fn stage(cwd: &Path, files: Option<&[String]>, env: Env) -> Result<()> {
    let scratch = !env.is_empty();
    // A scratch index must not touch the shared part of the user's split index.
    let config: &[&str] = if scratch {
        &[
            "-c",
            "core.splitIndex=false",
            "-c",
            "splitIndex.sharedIndexExpire=never",
        ]
    } else {
        &[]
    };
    let with = |args: &[&'static str]| [config, args].concat();
    let Some(files) = files else {
        let conflicted = files_with_markers(cwd, env)?;
        if !conflicted.is_empty() {
            return Err(VcsError(format!(
                "Cannot commit with unresolved merge conflicts in {}. Resolve them, then commit.",
                conflicted.join(", ")
            )));
        }
        git(cwd, &os_args(&with(&["add", "-A"])), env, None, false)?;
        return Ok(());
    };
    if let Some(op) = operation_in_progress(cwd)? {
        return Err(VcsError(format!(
            "Cannot commit selected files during a {op}. Commit all files to finish the {op}."
        )));
    }
    let ignored = staged_ignored(cwd, files, env)?;
    if scratch {
        let from = if has_head(cwd)? { "HEAD" } else { "--empty" };
        let args = [&with(&["read-tree"])[..], &[from]].concat();
        git(cwd, &os_args(&args), env, None, false)?;
    } else {
        // A deletion that is already staged matches no `git add` until its entry is back.
        on_files(cwd, &["reset", "--quiet"], literal_pathspecs(files), env)?;
    }
    if !ignored.is_empty() {
        let records: String = ignored.values().map(String::as_str).collect();
        git(
            cwd,
            &os_args(&with(&["update-index", "-z", "--index-info"])),
            env,
            Some(records.into_bytes()),
            false,
        )?;
        // `add -u` takes files under an ignored folder, which `add -A` refuses.
        on_files(
            cwd,
            &with(&["add", "-u"]),
            literal_pathspecs(ignored.keys()),
            env,
        )?;
    }
    let rest: Vec<&String> = files.iter().filter(|f| !ignored.contains_key(*f)).collect();
    if !rest.is_empty() {
        on_files(cwd, &with(&["add", "-A"]), literal_pathspecs(rest), env)?;
    }
    Ok(())
}

/// Copies an index with its time, rounded down: Git distrusts entries written in the same second
/// as the index, and must go on doing so.
fn copy_index(from: &Path, to: &Path) -> std::io::Result<()> {
    let modified = std::fs::metadata(from)?.modified()?;
    std::fs::copy(from, to)?;
    let second = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    std::fs::File::options()
        .write(true)
        .open(to)?
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(second))
}

/// Removes a scratch index, and the lock Git may have left beside it.
struct ScratchFile(PathBuf);

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(lock_of(&self.0));
    }
}

fn lock_of(index: &Path) -> PathBuf {
    let mut lock = index.as_os_str().to_owned();
    lock.push(".lock");
    lock.into()
}

/// What a commit of `files` (or everything) would contain, for its message: the staged
/// name-status summary and patch, read from a copy of the index so nothing stays staged.
pub fn commit_context(cwd: &Path, files: Option<&[String]>) -> Result<(String, String)> {
    let index = git_dir_file(cwd, "index")?;
    let temp = ScratchFile(std::env::temp_dir().join(format!(
        "ochre-commit-index-{}-{}",
        std::process::id(),
        uuid_like()
    )));
    if index.exists() {
        copy_index(&index, &temp.0).map_err(|e| VcsError(e.to_string()))?;
    }
    let env = [("GIT_INDEX_FILE", temp.0.clone().into_os_string())];
    stage(cwd, files, &env)?;
    let summary = diff(cwd, &["--cached", "--name-status"], &env)?;
    let patch = diff(
        cwd,
        &["--cached", "--no-color", "--patch", "--minimal"],
        &env,
    )?;
    Ok((
        String::from_utf8_lossy(&summary).trim().to_owned(),
        String::from_utf8_lossy(&patch).into_owned(),
    ))
}

/// The index as it was before a commit staged into it. Git rolls back its own index lock when a
/// commit fails; staging beforehand needs the same, or a refused commit replaces what the user
/// had staged (T3 #48959).
struct IndexSnapshot {
    root: PathBuf,
    index: PathBuf,
    backup: ScratchFile,
    head: Option<String>,
    /// The index once the commit's changes were staged.
    staged: Option<BTreeMap<String, String>>,
}

impl IndexSnapshot {
    fn take(cwd: &Path) -> Result<Self> {
        let failed = |_| VcsError("Could not save the Git index before staging the commit.".into());
        let mut index = git_dir_file(cwd, "index")?;
        if index.is_symlink() {
            index = std::fs::canonicalize(&index).map_err(failed)?;
        }
        // Beside the index, so putting it back is a rename.
        let backup = ScratchFile(index.with_file_name(format!(
            "ochre-commit-index-{}-{}",
            std::process::id(),
            uuid_like()
        )));
        let env = [("GIT_INDEX_FILE", backup.0.clone().into_os_string())];
        if index.exists() {
            copy_index(&index, &backup.0).map_err(failed)?;
        } else {
            git(cwd, &os_args(&["read-tree", "--empty"]), &env, None, false)?;
        }
        // A split index points at a shared part that staging may expire.
        git(
            cwd,
            &os_args(&[
                "-c",
                "core.splitIndex=false",
                "update-index",
                "--no-split-index",
            ]),
            &env,
            None,
            false,
        )?;
        Ok(Self {
            root: PathBuf::from(run(cwd, &["rev-parse", "--show-toplevel"])?),
            head: head(cwd)?,
            index,
            backup,
            staged: None,
        })
    }

    fn entries(&self) -> Result<BTreeMap<String, String>> {
        let out = git(
            &self.root,
            &os_args(&["ls-files", "--stage", "-z"]),
            &[],
            None,
            false,
        )?;
        Ok(entries_by_path(&out.stdout))
    }

    fn restore(self) -> Result<()> {
        let lock = lock_of(&self.index);
        let started = Instant::now();
        loop {
            match std::fs::File::create_new(&lock) {
                Ok(_) => break,
                Err(e)
                    if e.kind() == std::io::ErrorKind::NotFound
                        || started.elapsed() > INDEX_LOCK_WAIT =>
                {
                    return Err(VcsError(e.to_string()));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        let restored = self.restore_locked();
        let _ = std::fs::remove_file(&lock);
        restored
    }

    fn restore_locked(&self) -> Result<()> {
        // The index belongs to what is checked out now: after a switch the old one is stale.
        if head(&self.root)? != self.head {
            return Ok(());
        }
        if let Some(staged) = &self.staged {
            // Git unlocks the index while hooks run: what others staged meanwhile stays.
            let current = self.entries()?;
            let mut records = String::new();
            for file in staged.keys().chain(current.keys()).collect::<BTreeSet<_>>() {
                let (was, now) = (staged.get(file), current.get(file));
                if was == now {
                    continue;
                }
                let id = now
                    .or(was)
                    .and_then(|r| r.split(' ').nth(1))
                    .unwrap_or_default();
                // Mode 0 takes the path out, whatever the id.
                records.push_str(&format!("0 {id}\t{file}\0"));
                records.push_str(now.map_or("", String::as_str));
            }
            if !records.is_empty() {
                git(
                    &self.root,
                    &os_args(&[
                        "-c",
                        "core.splitIndex=false",
                        "update-index",
                        "-z",
                        "--index-info",
                    ]),
                    &[("GIT_INDEX_FILE", self.backup.0.clone().into_os_string())],
                    Some(records.into_bytes()),
                    false,
                )?;
            }
        }
        std::fs::rename(&self.backup.0, &self.index).map_err(|e| VcsError(e.to_string()))
    }
}

fn head(cwd: &Path) -> Result<Option<String>> {
    run_ok(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"])
}

/// A message body without the blank lines around it; its first line keeps its indentation, which
/// can make it code (T3 #53272).
pub fn message_body(body: &str) -> &str {
    let mut body = body.trim_end();
    while let Some((line, rest)) = body.split_once('\n') {
        if !line.trim().is_empty() {
            break;
        }
        body = rest;
    }
    body
}

/// Commits every change or only `files` with `subject` and `body` (T3's commit step), hooks
/// running as usual and reported through `on_event` (from git's trace2 events). Without a commit
/// the index is as it was before. With `expected_branch` nothing is committed to another branch.
pub fn commit(
    cwd: &Path,
    expected_branch: Option<&str>,
    subject: &str,
    body: &str,
    files: Option<&[String]>,
    on_event: &mut dyn FnMut(CommitEvent),
) -> Result<CommitOutcome> {
    require_branch(cwd, expected_branch)?;
    let mut snapshot = IndexSnapshot::take(cwd)?;
    let before = snapshot.head.clone();
    let result = commit_staged(
        cwd,
        expected_branch,
        subject,
        body,
        files,
        &mut snapshot,
        on_event,
    );
    if !matches!(result, Ok(CommitOutcome::Created { .. })) {
        if let Err(e) = snapshot.restore() {
            let why = match &result {
                Err(error) => error.0.clone(),
                Ok(_) => "Nothing was committed.".to_owned(),
            };
            return Err(VcsError(format!(
                "{why}\nWhat was staged before could not be put back: {e}"
            )));
        }
        return result;
    }
    if let Some(files) = files {
        // The commit is made; an index that could not follow it is not worth an error.
        let _ = follow_commit(cwd, files, before);
    }
    result
}

fn require_branch(cwd: &Path, expected: Option<&str>) -> Result<()> {
    match expected {
        Some(expected) if crate::vcs::current_branch(cwd)?.as_deref() != Some(expected) => {
            Err(VcsError(format!(
                "{expected} is no longer checked out at {}. Nothing was committed.",
                cwd.display()
            )))
        }
        _ => Ok(()),
    }
}

fn commit_staged(
    cwd: &Path,
    expected_branch: Option<&str>,
    subject: &str,
    body: &str,
    files: Option<&[String]>,
    snapshot: &mut IndexSnapshot,
    on_event: &mut dyn FnMut(CommitEvent),
) -> Result<CommitOutcome> {
    stage(cwd, files, &[])?;
    snapshot.staged = Some(snapshot.entries()?);
    let only = ["--only", "--pathspec-from-file=-", "--pathspec-file-nul"];
    let has_changes = match files {
        // The rest of the index can hold other changes, so Git is asked about these files.
        Some(files) => {
            let mut args = vec!["commit", "--dry-run", "--short", "--untracked-files=no"];
            args.extend(only);
            let out = git(
                cwd,
                &os_args(&args),
                &[],
                Some(literal_pathspecs(files)),
                true,
            )?;
            if !matches!(out.code, 0 | 1) {
                return Err(VcsError(out.stderr_text()));
            }
            out.code == 0
        }
        None => {
            let args = [&DIFF[..], &["--cached", "--quiet"]].concat();
            git(cwd, &os_args(&args), &[], None, true)?.code != 0
        }
    };
    if !has_changes && operation_in_progress(cwd)? != Some("merge") {
        return Ok(CommitOutcome::NothingToCommit);
    }
    // Git labels the UTF-8 bytes passed to -m with i18n.commitEncoding without converting them.
    let mut args: Vec<String> = ["-c", "i18n.commitEncoding=UTF-8", "commit", "-m"]
        .map(String::from)
        .into();
    args.push(subject.into());
    let body = message_body(body);
    if !body.is_empty() {
        args.push("-m".into());
        args.push(body.into());
    }
    let stdin = files.map(|f| {
        args.extend(only.map(String::from));
        literal_pathspecs(f)
    });
    // Staging can take a while, and another client may switch the checkout meanwhile (T3 #47526).
    require_branch(cwd, expected_branch)?;
    let out = run_traced(cwd, &args, &[], stdin, on_event)?;
    if out.code != 0 {
        let detail = out.output.trim();
        return Err(VcsError(if detail.is_empty() {
            "git commit failed".to_owned()
        } else {
            detail.to_owned()
        }));
    }
    let sha = run(cwd, &["rev-parse", "HEAD"])?;
    Ok(CommitOutcome::Created { sha })
}

/// Brings the index to a commit of `files`. `--only` commits from an index of its own, so a hook
/// that reformats or adds files leaves the real one behind (T3 #47412). A file the hook added is
/// followed only when the user had nothing staged for it.
fn follow_commit(cwd: &Path, files: &[String], before: Option<String>) -> Result<()> {
    let selected: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    let is_or_is_in = |file: &str, set: &BTreeSet<&str>| {
        set.contains(file)
            || file
                .match_indices('/')
                .any(|(i, _)| set.contains(&file[..i]))
    };
    let mut paths = files.to_vec();
    let line = run(cwd, &["rev-list", "--parents", "-1", "HEAD"])?;
    let mut ids = line.split(' ').map(str::to_owned);
    let created = ids.next().unwrap_or_default();
    // Otherwise a post-commit hook moved on, and what it did is its own.
    if ids.next() == before {
        let base = match before {
            Some(sha) => sha,
            None => git(
                cwd,
                &os_args(&["hash-object", "-t", "tree", "--stdin"]),
                &[],
                Some(Vec::new()),
                false,
            )?
            .text(),
        };
        let names = ["--name-only", "--no-renames", "-z"];
        let committed = nul_paths(&diff(
            cwd,
            &[&names[..], &[&base, &created, "--"]].concat(),
            &[],
        )?);
        let extra: Vec<String> = committed
            .into_iter()
            .filter(|f| !is_or_is_in(f, &selected))
            .collect();
        if !extra.is_empty() {
            let staged = nul_paths(&diff(
                cwd,
                &[&names[..], &["--cached", &base, "--"]].concat(),
                &[],
            )?);
            let staged: BTreeSet<&str> = staged
                .iter()
                .map(String::as_str)
                .filter(|f| !is_or_is_in(f, &selected))
                .collect();
            // Also not a folder that replaced a staged file, or the other way round.
            paths.extend(extra.into_iter().filter(|f| {
                !is_or_is_in(f, &staged) && !staged.iter().any(|s| s.starts_with(&format!("{f}/")))
            }));
        }
    }
    on_files(
        cwd,
        &["reset", "--quiet", "HEAD"],
        literal_pathspecs(&paths),
        &[],
    )
}
