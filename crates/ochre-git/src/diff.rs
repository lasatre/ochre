//! Diffs between checkpoints, and between a checkpoint and the current working tree.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::capture::{Checkpoint, ensure_cone_sparse, snapshot_tree};
use crate::error::CheckpointError;
use crate::process::{RepoInfo, git, os_args};

pub use ochre_wire::{FileDiff, FileStatus};

/// Diffs `from` against `to`, or against the current working tree when `to` is None. Paths are
/// repository-relative; the working tree comparison includes untracked non-ignored files and
/// respects `.gitignore`, exactly as a capture would see it.
pub fn diff(
    workspace: &Path,
    from: &Checkpoint,
    to: Option<&Checkpoint>,
) -> Result<Vec<FileDiff>, CheckpointError> {
    diff_with(workspace, from, to, false)
}

/// [diff], optionally hiding whitespace-only edits as T3's `--ignore-all-space` does.
pub fn diff_with(
    workspace: &Path,
    from: &Checkpoint,
    to: Option<&Checkpoint>,
    ignore_whitespace: bool,
) -> Result<Vec<FileDiff>, CheckpointError> {
    if let Some(files) =
        to.and_then(|to| recent(&asked(workspace, &from.tree, &to.tree, ignore_whitespace)))
    {
        return Ok(files);
    }
    let info = RepoInfo::resolve(workspace)?;
    ensure_cone_sparse(&info)?;
    let (from_tree, to_tree) = match to {
        Some(to) => std::thread::scope(|scope| {
            let to = scope.spawn(|| verify_tree(workspace, &to.tree));
            let from = verify_tree(workspace, &from.tree);
            Ok::<_, CheckpointError>((from?, joined(to)?))
        })?,
        None => {
            let from = verify_tree(workspace, &from.tree)?;
            let to = snapshot_tree(workspace, &info, Some(&from))?;
            (from, to)
        }
    };
    diff_trees(workspace, &from_tree, &to_tree, ignore_whitespace)
}

/// The folder, both trees, and whether whitespace is ignored.
type Asked = (PathBuf, String, String, bool);
type Answered = (Asked, Instant, Vec<FileDiff>);

/// Short, since attributes and settings can change how the same trees compare. The end of a turn
/// asks for the same two trees a few times in a row.
const RECENT: Duration = Duration::from_secs(5);
const RECENT_BYTES: usize = 512 * 1024;
const RECENT_MAX: usize = 8;

fn asked(workspace: &Path, from: &str, to: &str, ignore_whitespace: bool) -> Asked {
    let folder = workspace.to_path_buf();
    (folder, from.to_owned(), to.to_owned(), ignore_whitespace)
}

fn answered() -> std::sync::MutexGuard<'static, Vec<Answered>> {
    static ANSWERED: Mutex<Vec<Answered>> = Mutex::new(Vec::new());
    let mut all = ANSWERED.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(_, at, _)| at.elapsed() < RECENT);
    all
}

fn recent(key: &Asked) -> Option<Vec<FileDiff>> {
    let all = answered();
    let (_, _, files) = all.iter().find(|(asked, ..)| asked == key)?;
    Some(files.clone())
}

fn remember(key: Asked, files: &[FileDiff]) {
    let bytes: usize = files.iter().map(|f| f.patch.len()).sum();
    let mut all = answered();
    if bytes <= RECENT_BYTES && all.len() < RECENT_MAX {
        all.push((key, Instant::now(), files.to_vec()));
    }
}

/// The files that differ between two tree objects.
pub(crate) fn diff_trees(
    workspace: &Path,
    from_tree: &str,
    to_tree: &str,
    ignore_whitespace: bool,
) -> Result<Vec<FileDiff>, CheckpointError> {
    let key = asked(workspace, from_tree, to_tree, ignore_whitespace);
    if let Some(files) = recent(&key) {
        return Ok(files);
    }
    let mut common = os_args(&[
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--submodule=short",
        // `ignore=all` would hide an update that is part of the commit (T3 #61245).
        "--ignore-submodules=none",
        "--find-renames",
    ]);
    if ignore_whitespace {
        common.push(OsString::from("--ignore-all-space"));
    }
    common.push(OsString::from(from_tree));
    common.push(OsString::from(to_tree));

    let mut raw_args = os_args(&[
        "-c",
        "diff.relative=false",
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff",
        "--raw",
        "-z",
        "--no-abbrev",
    ]);
    raw_args.extend(common.iter().cloned());
    let mut numstat_args = os_args(&["diff", "--numstat", "-z"]);
    numstat_args.extend(common.iter().cloned());
    let mut patch_args = os_args(&["diff", "--patch"]);
    patch_args.extend(common.iter().cloned());
    // Three looks at the same two trees, which nothing changes.
    let run = |args: &[OsString]| git(workspace, args, &[], None, false).map(|out| out.stdout);
    let (raw, numstat, patches) = std::thread::scope(|scope| {
        let numstat = scope.spawn(|| run(&numstat_args));
        let patches = scope.spawn(|| run(&patch_args));
        let raw = run(&raw_args);
        (raw, joined(numstat), joined(patches))
    });
    let mut records = parse_raw_records(&raw?)?;
    let numstat = parse_numstat(&numstat?, from_tree, to_tree)?;
    // `--raw` still lists files whose only edits are whitespace; numstat and the patch drop them.
    if ignore_whitespace {
        let kept: std::collections::HashSet<&str> =
            numstat.iter().map(|(_, path)| path.as_str()).collect();
        records.retain(|record| kept.contains(record.path.as_str()));
    }
    let counts: Vec<(u64, u64)> = numstat.iter().map(|(counts, _)| *counts).collect();
    if counts.len() != records.len() {
        return Err(CheckpointError::UnexpectedGitOutput {
            operation: "git diff --numstat".to_owned(),
            detail: format!(
                "{} numstat records for {} raw records",
                counts.len(),
                records.len()
            ),
        });
    }

    let sections = split_patch_sections(&patches?);
    if sections.len() != records.len() {
        return Err(CheckpointError::UnexpectedGitOutput {
            operation: "git diff --patch".to_owned(),
            detail: format!(
                "{} patch sections for {} changed files",
                sections.len(),
                records.len()
            ),
        });
    }

    let mut files = Vec::with_capacity(records.len());
    for ((record, (additions, deletions)), patch) in records.iter().zip(counts).zip(sections) {
        let (additions, deletions, patch) = if !record.links && is_binary_format(&record.path) {
            (0, 0, collapse_patch(&patch))
        } else {
            (additions, deletions, patch)
        };
        files.push(FileDiff {
            path: record.path.clone(),
            status: record.status,
            previous_path: record.previous_path.clone(),
            additions,
            deletions,
            patch,
        });
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    remember(key, &files);
    Ok(files)
}

/// A panic of the thread goes on in this one.
pub(crate) fn joined<T>(thread: std::thread::ScopedJoinHandle<'_, T>) -> T {
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// Extensions of formats that are not text, whatever Git thinks: it calls a file binary only for
/// a NUL in the first 8 KB (T3's `isBinaryFormat`, #53190). SVG is the image format that is text.
const BINARY_FORMATS: &[&str] = &[
    "pdf", "apng", "avif", "bmp", "gif", "ico", "heic", "heif", "jfif", "jpeg", "jpg", "png",
    "tif", "tiff", "webp", "avi", "m2t", "m2ts", "m4v", "mkv", "mov", "mp4", "ogv", "webm", "mp3",
    "wav", "ogg", "oga", "flac", "aac", "m4a", "opus", "aiff", "weba", "ttf", "otf", "woff",
    "woff2", "zip", "jar", "tar", "gz", "tgz", "dmg", "sqlite", "sqlite3", "db", "docx", "xlsx",
    "pptx", "odt", "ods", "odp", "epub",
];

fn is_binary_format(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| BINARY_FORMATS.iter().any(|b| ext.eq_ignore_ascii_case(b)))
}

/// A file's patch with its text hunks replaced by the line Git prints for a binary file.
fn collapse_patch(patch: &str) -> String {
    let Some(at) = patch.find("\n--- ") else {
        return patch.to_owned();
    };
    let mut names = patch[at + 1..].lines();
    let mut name = |mark: &str| {
        let line = names.next()?.strip_prefix(mark)?;
        Some(line.strip_suffix('\t').unwrap_or(line))
    };
    let (Some(old), Some(new)) = (name("--- "), name("+++ ")) else {
        return patch.to_owned();
    };
    format!("{}\nBinary files {old} and {new} differ\n", &patch[..at])
}

struct RawRecord {
    /// A symbolic link or submodule on every side: its content is a path or a commit id.
    links: bool,
    status: FileStatus,
    path: String,
    previous_path: Option<String>,
}

/// Records are ":<old mode> <new mode> <old oid> <new oid> <status> NUL <path> [NUL <new path>] NUL".
fn parse_raw_records(stdout: &[u8]) -> Result<Vec<RawRecord>, CheckpointError> {
    let text = String::from_utf8_lossy(stdout);
    let parts: Vec<&str> = text.split('\0').collect();
    let bad = |detail: String| CheckpointError::UnexpectedGitOutput {
        operation: "git diff --raw".to_owned(),
        detail,
    };

    let mut records = Vec::new();
    let mut index = 0;
    while index < parts.len() {
        let meta = parts[index];
        if meta.is_empty() {
            break;
        }
        let body = meta
            .strip_prefix(':')
            .ok_or_else(|| bad(format!("record {meta:?} does not start with ':'")))?;
        let segments: Vec<&str> = body.split(' ').collect();
        if segments.len() < 5 {
            return Err(bad(format!("raw record {meta:?} has too few fields")));
        }
        let letter = segments[4]
            .chars()
            .next()
            .ok_or_else(|| bad("raw record without a status letter".to_owned()))?;
        let old_path_index = index + 1;
        let mut path_index = old_path_index;
        let (status, previous_path) = match letter {
            'A' => (FileStatus::Added, None),
            'M' | 'T' => (FileStatus::Modified, None),
            'D' => (FileStatus::Deleted, None),
            // Copies keep their source like a rename; type changes show as modifications.
            'R' | 'C' => {
                path_index += 1;
                let previous = parts
                    .get(old_path_index)
                    .ok_or_else(|| bad("rename record without an old path".to_owned()))?;
                (FileStatus::Renamed, Some((*previous).to_owned()))
            }
            other => {
                return Err(bad(format!("unexpected diff status {other:?}")));
            }
        };
        let path = parts
            .get(path_index)
            .ok_or_else(|| bad("raw record without a path".to_owned()))?;
        let links = segments[..2]
            .iter()
            .all(|mode| matches!(*mode, "120000" | "160000" | "000000"));
        records.push(RawRecord {
            links,
            status,
            path: (*path).to_owned(),
            previous_path,
        });
        index = path_index + 1;
    }
    Ok(records)
}

/// One file's (additions, deletions) and its (new) path.
type NumstatRecord = ((u64, u64), String);

/// Records are "<adds>\t<dels>\t<path>", with renames followed by the old and new path as separate
/// NUL-terminated fields. One entry per changed file.
fn parse_numstat(
    stdout: &[u8],
    from_tree: &str,
    to_tree: &str,
) -> Result<Vec<NumstatRecord>, CheckpointError> {
    let text = String::from_utf8_lossy(stdout);
    let parts: Vec<&str> = text.split('\0').collect();
    let bad = |detail: String| CheckpointError::UnexpectedGitOutput {
        operation: format!("git diff --numstat {from_tree} {to_tree}"),
        detail,
    };

    let mut counts = Vec::new();
    let mut index = 0;
    while index < parts.len() {
        let record = parts[index];
        if record.is_empty() {
            break;
        }
        let first_tab = record
            .find('\t')
            .ok_or_else(|| bad(format!("numstat record {record:?} has no counts")))?;
        let second_tab = record[first_tab + 1..]
            .find('\t')
            .map(|offset| first_tab + 1 + offset)
            .ok_or_else(|| bad(format!("numstat record {record:?} has one count")))?;
        let additions = parse_count(&record[..first_tab])?;
        let deletions = parse_count(&record[first_tab + 1..second_tab])?;
        // A rename's path field is empty; its old and new paths follow as their own fields.
        let path = if record[second_tab + 1..].is_empty() {
            index += 3;
            parts.get(index - 1).copied().unwrap_or_default()
        } else {
            index += 1;
            &record[second_tab + 1..]
        };
        counts.push(((additions, deletions), path.to_owned()));
    }
    Ok(counts)
}

fn parse_count(field: &str) -> Result<u64, CheckpointError> {
    if field == "-" {
        return Ok(0);
    }
    field
        .parse::<u64>()
        .map_err(|_| CheckpointError::UnexpectedGitOutput {
            operation: "git diff --numstat".to_owned(),
            detail: format!("bad change count {field:?}"),
        })
}

/// Each file's section starts at its `diff --git` header; patch context lines always carry a
/// leading space, so content cannot start a new section.
fn split_patch_sections(stdout: &[u8]) -> Vec<String> {
    let mut sections = Vec::new();
    let mut current = String::new();
    for line in String::from_utf8_lossy(stdout).lines() {
        if line.starts_with("diff --git ") && !current.is_empty() {
            sections.push(std::mem::take(&mut current));
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.is_empty() {
        sections.push(current);
    }
    sections
}

/// Checkpoints carry full oids; anything else is rejected before it can reach a git command.
pub(crate) fn verify_tree(workspace: &Path, oid: &str) -> Result<String, CheckpointError> {
    if !is_full_oid(oid) {
        return Err(CheckpointError::InvalidCheckpoint(format!(
            "tree oid {oid:?} is not a full object id"
        )));
    }
    let probe = format!("{oid}^{{tree}}");
    let out = git(
        workspace,
        &os_args(&["rev-parse", "--verify", "-q", &probe]),
        &[],
        None,
        true,
    )?;
    if out.code != 0 {
        return Err(CheckpointError::TreeMissing {
            oid: oid.to_owned(),
        });
    }
    Ok(out.text())
}

fn is_full_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.chars().all(|c| c.is_ascii_hexdigit())
}
