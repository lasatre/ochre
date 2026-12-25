//! The files of the folder a thread works in, as T3's `WorkspaceEntries` and
//! `WorkspaceFileSystem` serve them: an index of paths for quick open and `@` mentions, one
//! folder at a time for the file tree, and capped, read-only file reads that never leave the
//! workspace.
//!
//! T3 indexes with the fff library (a filesystem scan that honours `.gitignore`); Ochre asks git
//! for the same set (`git ls-files --cached --others --exclude-standard`) and walks the folder
//! when it is not a repository.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use ochre_wire::workspace::{ContentMatch, ContentOptions, ContentSearch, Search};

/// T3's `WORKSPACE_INDEX_MAX_ENTRIES`.
pub const MAX_ENTRIES: usize = 25_000;
/// T3's `PROJECT_SEARCH_ENTRIES_MAX_LIMIT`.
pub const MAX_SEARCH_LIMIT: usize = 200;
/// T3's `PROJECT_READ_FILE_MAX_BYTES`.
pub const MAX_READ_BYTES: usize = 1 << 20;
/// How long an index is trusted before the next search builds it again.
const STALE_AFTER: Duration = Duration::from_secs(30);

pub use ochre_wire::{Entry, EntryKind, ReadFile};

/// Why a file cannot be shown, with T3's messages (`filePreviewMode.ts`).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    #[error("'{0}' does not exist.")]
    Missing(String),
    #[error("The path is a directory or special file, not a regular file.")]
    NotAFile,
    #[error("The file is binary and cannot be displayed as text.")]
    Binary,
    #[error("The requested path is outside the workspace.")]
    OutsideRoot,
    #[error("The path resolves to a location outside the workspace.")]
    ResolvesOutsideRoot,
    #[error("The file could not be accessed or read. It may be missing or inaccessible.")]
    Failed,
    #[error("The file is too large.")]
    TooLarge,
    #[error(
        "{0} changed on disk while you were editing. Open it again to choose which version to keep."
    )]
    Changed(String),
}

struct Index {
    entries: Arc<Vec<Entry>>,
    truncated: bool,
    built: Instant,
}

/// Indexes by workspace folder, rebuilt when stale.
#[derive(Default)]
pub(crate) struct Indexes {
    by_root: Mutex<HashMap<PathBuf, Index>>,
}

impl Indexes {
    fn get(&self, root: &Path) -> (Arc<Vec<Entry>>, bool) {
        {
            let indexes = self.by_root.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(index) = indexes.get(root)
                && index.built.elapsed() < STALE_AFTER
            {
                return (index.entries.clone(), index.truncated);
            }
        }
        let (entries, truncated) = build(root);
        let entries = Arc::new(entries);
        self.by_root
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                root.to_path_buf(),
                Index {
                    entries: entries.clone(),
                    truncated,
                    built: Instant::now(),
                },
            );
        (entries, truncated)
    }

    /// Forgets a folder's index (a turn finished, so files may have changed).
    pub(crate) fn invalidate(&self, root: &Path) {
        self.by_root
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(root);
    }

    /// Every indexed file and folder, and whether the index was cut at [`MAX_ENTRIES`].
    pub(crate) fn entries(&self, root: &Path) -> (Arc<Vec<Entry>>, bool) {
        self.get(root)
    }

    pub(crate) fn search(
        &self,
        root: &Path,
        query: &str,
        kind: Option<EntryKind>,
        limit: usize,
    ) -> Search {
        let (entries, truncated) = self.get(root);
        search(
            &entries,
            query,
            kind,
            limit.min(MAX_SEARCH_LIMIT),
            truncated,
        )
    }
}

/// The workspace's files and the folders that hold them, files and folders sorted by path.
fn build(root: &Path) -> (Vec<Entry>, bool) {
    let files = git_files(root).unwrap_or_else(|| walk_files(root));
    let truncated = files.len() > MAX_ENTRIES;
    let mut dirs = BTreeSet::new();
    for file in &files {
        let mut at = file.as_str();
        while let Some((parent, _)) = at.rsplit_once('/') {
            if !dirs.insert(parent.to_owned()) {
                break;
            }
            at = parent;
        }
    }
    let mut entries: Vec<Entry> = dirs
        .into_iter()
        .map(|path| Entry {
            path,
            kind: EntryKind::Directory,
            ignored: false,
        })
        .chain(files.into_iter().map(|path| Entry {
            path,
            kind: EntryKind::File,
            ignored: false,
        }))
        .collect();
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries.truncate(MAX_ENTRIES);
    (entries, truncated)
}

fn git_files(root: &Path) -> Option<Vec<String>> {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "core.quotepath=off",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ])
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let mut files: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|p| !p.is_empty())
        // A deleted tracked file is still listed until it is staged.
        .filter(|p| root.join(p).is_file())
        .map(str::to_owned)
        .collect();
    files.sort();
    files.dedup();
    Some(files)
}

fn walk_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let walker = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| e.file_name() != ".git");
    for entry in walker.flatten() {
        if files.len() > MAX_ENTRIES {
            break;
        }
        if entry.file_type().is_file()
            && let Ok(rel) = entry.path().strip_prefix(root)
        {
            files.push(slash_path(rel));
        }
    }
    files.sort();
    files
}

fn slash_path(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// T3's `normalizeSearchQuery` for paths: trimmed, lowercase, leading `@`, `/`, `./` and `../`
/// dropped. Any other leading dot is part of a name, as in `.env`.
pub fn normalize_query(query: &str) -> String {
    let mut rest = query.trim();
    loop {
        let dots = rest.len() - rest.trim_start_matches('.').len();
        let after = &rest[dots..];
        rest = if let Some(tail) = rest.strip_prefix(['@', '/']) {
            tail
        } else if matches!(dots, 1 | 2) && (after.is_empty() || after.starts_with('/')) {
            after
        } else {
            return rest.to_lowercase();
        };
    }
}

/// T3's `scoreSubsequenceMatch`: lower is better, `None` when `query` is not a subsequence.
pub fn subsequence_score(value: &str, query: &str) -> Option<usize> {
    let query: Vec<char> = query.chars().collect();
    if query.is_empty() {
        return Some(0);
    }
    let value: Vec<char> = value.chars().collect();
    let (mut q, mut first, mut prev, mut gaps) = (0, None, None::<usize>, 0);
    for (i, c) in value.iter().enumerate() {
        if *c != query[q] {
            continue;
        }
        first.get_or_insert(i);
        if let Some(p) = prev {
            gaps += i - p - 1;
        }
        prev = Some(i);
        q += 1;
        if q == query.len() {
            let first = first.unwrap_or(i);
            let span = i - first + 1 - query.len();
            let length = (value.len() - query.len()).min(64);
            return Some(first * 2 + gaps * 3 + span + length);
        }
    }
    None
}

/// Paths matching `query`, best first: a match in the file name beats one spread over the
/// folders, and a query with `/` matches the whole path.
pub fn search(
    entries: &[Entry],
    query: &str,
    kind: Option<EntryKind>,
    limit: usize,
    truncated: bool,
) -> Search {
    let query = normalize_query(query);
    let wanted = entries.iter().filter(|e| kind.is_none_or(|k| e.kind == k));
    if query.is_empty() {
        let found: Vec<Entry> = wanted.cloned().collect();
        let more = found.len() > limit;
        return Search {
            entries: found.into_iter().take(limit).collect(),
            truncated: truncated || more,
        };
    }
    let whole_path = query.contains('/');
    let mut scored: Vec<(usize, &Entry)> = wanted
        .filter_map(|e| {
            let lower = e.path.to_lowercase();
            let name = lower.rsplit('/').next().unwrap_or(&lower);
            let in_name = (!whole_path)
                .then(|| subsequence_score(name, &query))
                .flatten();
            let in_path = subsequence_score(&lower, &query).map(|s| s + 32);
            in_name.into_iter().chain(in_path).min().map(|s| (s, e))
        })
        .collect();
    scored.sort_by(|(a, x), (b, y)| {
        a.cmp(b)
            .then(x.path.len().cmp(&y.path.len()))
            .then(x.path.cmp(&y.path))
    });
    let more = scored.len() > limit;
    Search {
        entries: scored
            .into_iter()
            .take(limit)
            .map(|(_, e)| e.clone())
            .collect(),
        truncated: more,
    }
}

/// T3's `projects.writeFile` for a new file (a plan saved to the workspace): `relative` inside
/// `root`, its folders made, an existing file replaced. Returns the path as saved, relative.
pub fn create_file(root: &Path, relative: &str, contents: &str) -> Result<String, ReadError> {
    let relative = relative.trim();
    if relative.is_empty() || relative.ends_with(['/', '\\']) {
        return Err(ReadError::NotAFile);
    }
    write_file(root, relative, contents, None)?;
    Ok(relative.trim_start_matches("./").replace('\\', "/"))
}

/// A file that opened below the read limit can grow past it while somebody types.
const COMPARE_MAX_BYTES: u64 = 8 * MAX_READ_BYTES as u64;

/// The saves under way, by file. Two saves made from the same text must not both replace it, so
/// a save holds its file's lock from the check to the replacement.
static SAVES: Mutex<BTreeMap<String, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());

fn save_lock(target: &Path) -> Arc<Mutex<()>> {
    let mut saves = SAVES.lock().unwrap_or_else(|e| e.into_inner());
    saves.retain(|_, lock| Arc::strong_count(lock) > 1);
    saves
        .entry(target.to_string_lossy().to_lowercase())
        .or_default()
        .clone()
}

/// T3's `projects.writeFile`: writes a workspace file through a temporary one, so a failed write
/// leaves the old text. With `replaces` (see [`ochre_wire::workspace::revision`]) only a file
/// that holds one of those texts, or `contents` already, is written; any other, or none, is
/// [`ReadError::Changed`]. Without, whatever is there goes, and missing folders are made.
pub fn write_file(
    root: &Path,
    relative: &str,
    contents: &str,
    replaces: Option<&[String]>,
) -> Result<(), ReadError> {
    let path = inside(root, relative)?;
    if path.is_dir() {
        return Err(ReadError::NotAFile);
    }
    let changed = || ReadError::Changed(relative.to_owned());
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(ReadError::NotAFile);
    };
    if replaces.is_none() {
        std::fs::create_dir_all(parent).map_err(|_| ReadError::Failed)?;
    }
    let parent = parent.canonicalize().map_err(|_| match replaces {
        Some(_) => changed(),
        None => ReadError::Failed,
    })?;
    // A link made the folder resolve elsewhere.
    if !root
        .canonicalize()
        .is_ok_and(|real_root| parent.starts_with(real_root))
    {
        return Err(ReadError::ResolvesOutsideRoot);
    }
    // The file a link stands for, so the link stays one.
    let target = path.canonicalize().unwrap_or_else(|_| parent.join(name));
    let lock = save_lock(&target);
    let _saving = lock.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = target.with_extension(format!(
        "{}.ochre-save",
        target.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    // The check comes after the new text is written out: only a rename follows it.
    let saved = std::fs::write(&tmp, contents)
        .map(|()| {
            // A script stays one that runs, and a private file private.
            #[cfg(unix)]
            if let Ok(meta) = std::fs::metadata(&target) {
                let _ = std::fs::set_permissions(&tmp, meta.permissions());
            }
        })
        .map_err(|_| ReadError::Failed)
        .and_then(|()| match replaces {
            Some(texts) if !holds_one_of(&target, contents, texts)? => Err(changed()),
            _ => std::fs::rename(&tmp, &target).map_err(|_| ReadError::Failed),
        });
    if saved.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    saved
}

/// Whether the file's text is `contents` (another client, or a save whose answer got lost, wrote
/// it) or one of `texts`. A deleted file holds none, which is not the same as an empty one.
fn holds_one_of(path: &Path, contents: &str, texts: &[String]) -> Result<bool, ReadError> {
    use std::io::Read;
    let mut bytes = Vec::new();
    match std::fs::File::open(path)
        .and_then(|f| f.take(COMPARE_MAX_BYTES + 1).read_to_end(&mut bytes))
    {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(ReadError::Failed),
    }
    if bytes == contents.as_bytes() {
        return Ok(true);
    }
    Ok(bytes.len() as u64 <= COMPARE_MAX_BYTES
        && std::str::from_utf8(&bytes)
            .is_ok_and(|disk| texts.contains(&ochre_wire::workspace::revision(disk))))
}

/// What git ignores in the workspace, for the tree to show dimmed: files, and folders whole
/// (`--directory`), 5,000 at most. Empty outside git.
pub fn ignored_entries(root: &Path) -> Vec<Entry> {
    let Ok(out) = std::process::Command::new("git")
        .args([
            "-c",
            "core.quotepath=off",
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
            "--",
            ".",
        ])
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|p| !p.is_empty())
        .take(5_000)
        .map(|p| Entry {
            path: p.trim_end_matches('/').to_owned(),
            kind: if p.ends_with('/') {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            ignored: true,
        })
        .collect()
}

/// Resolves `relative` inside `root`, refusing anything that leaves it.
fn inside(root: &Path, relative: &str) -> Result<PathBuf, ReadError> {
    let rel = Path::new(relative.trim_start_matches("./"));
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
    {
        return Err(ReadError::OutsideRoot);
    }
    let path = root.join(rel);
    if let (Ok(real), Ok(real_root)) = (path.canonicalize(), root.canonicalize())
        && !real.starts_with(&real_root)
    {
        return Err(ReadError::ResolvesOutsideRoot);
    }
    Ok(path)
}

/// One folder of the workspace for the file tree: `.git` hidden, folders first, git-ignored
/// entries marked.
pub fn list_dir(root: &Path, relative: &str) -> Result<Vec<Entry>, ReadError> {
    let dir = inside(root, relative)?;
    let read = std::fs::read_dir(&dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ReadError::Missing(relative.to_owned()),
        _ => ReadError::Failed,
    })?;
    let prefix = relative.trim_matches('/').trim_start_matches("./");
    let mut entries: Vec<Entry> = read
        .flatten()
        .filter(|e| e.file_name() != ".git")
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let kind = if e.path().is_dir() {
                EntryKind::Directory
            } else if e.path().is_file() {
                EntryKind::File
            } else {
                return None;
            };
            let path = if prefix.is_empty() || prefix == "." {
                name
            } else {
                format!("{prefix}/{name}")
            };
            Some(Entry {
                path,
                kind,
                ignored: false,
            })
        })
        .collect();
    mark_ignored(root, &mut entries);
    entries.sort_by(|a, b| {
        (a.kind == EntryKind::File)
            .cmp(&(b.kind == EntryKind::File))
            .then(a.path.to_lowercase().cmp(&b.path.to_lowercase()))
    });
    Ok(entries)
}

/// T3 marks entries git ignores (`git check-ignore --stdin`).
fn mark_ignored(root: &Path, entries: &mut [Entry]) {
    use std::io::Write;
    if entries.is_empty() {
        return;
    }
    let Ok(mut child) = std::process::Command::new("git")
        .args(["-c", "core.quotepath=off", "check-ignore", "-z", "--stdin"])
        .current_dir(root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return;
    };
    let input: Vec<u8> = entries
        .iter()
        .flat_map(|e| {
            let mut bytes = e.path.as_bytes().to_vec();
            bytes.push(0);
            bytes
        })
        .collect();
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&input);
    }
    let Ok(out) = child.wait_with_output() else {
        return;
    };
    let ignored: BTreeSet<String> = String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(|p| p.trim_end_matches('/').to_owned())
        .collect();
    for entry in entries {
        entry.ignored = ignored.contains(&entry.path);
    }
}

/// A workspace file's bytes, at most `max`.
pub fn read_bytes(root: &Path, relative: &str, max: u64) -> Result<Vec<u8>, ReadError> {
    let path = inside(root, relative)?;
    let meta = std::fs::metadata(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ReadError::Missing(relative.to_owned()),
        _ => ReadError::Failed,
    })?;
    if !meta.is_file() {
        return Err(ReadError::NotAFile);
    }
    if meta.len() > max {
        return Err(ReadError::TooLarge);
    }
    std::fs::read(&path).map_err(|_| ReadError::Failed)
}

/// The path of a file inside `root`, and its size, without reading it.
pub fn file_info(root: &Path, relative: &str) -> Result<(PathBuf, u64), ReadError> {
    let path = inside(root, relative)?;
    let meta = std::fs::metadata(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ReadError::Missing(relative.to_owned()),
        _ => ReadError::Failed,
    })?;
    if !meta.is_file() {
        return Err(ReadError::NotAFile);
    }
    Ok((path, meta.len()))
}

/// The width and height an image file declares, from its first bytes.
pub fn image_size(path: &Path) -> Option<(u32, u32)> {
    use ochre_wire::attachments::{IMAGE_HEAD_BYTES, image_size, image_type};
    use std::io::Read;
    image_type(path.file_name()?.to_str()?)?;
    let mut head = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(IMAGE_HEAD_BYTES)
        .read_to_end(&mut head)
        .ok()?;
    image_size(&head)
}

/// Reads a workspace file as text: at most [`MAX_READ_BYTES`], refused when binary.
pub fn read_file(root: &Path, relative: &str) -> Result<ReadFile, ReadError> {
    use std::io::Read;
    let path = inside(root, relative)?;
    let meta = std::fs::metadata(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ReadError::Missing(relative.to_owned()),
        _ => ReadError::Failed,
    })?;
    if !meta.is_file() {
        return Err(ReadError::NotAFile);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(MAX_READ_BYTES as u64).read_to_end(&mut bytes))
        .map_err(|_| ReadError::Failed)?;
    let truncated = meta.len() > bytes.len() as u64;
    if bytes.contains(&0) {
        return Err(ReadError::Binary);
    }
    let contents = match String::from_utf8(bytes) {
        Ok(text) => text,
        // A cut read may end inside a character; drop that tail as T3's streaming decode does.
        Err(e) if truncated && e.utf8_error().error_len().is_none() => {
            let valid = e.utf8_error().valid_up_to();
            let mut bytes = e.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).map_err(|_| ReadError::Binary)?
        }
        Err(_) => return Err(ReadError::Binary),
    };
    Ok(ReadFile {
        relative_path: relative.trim_start_matches("./").to_owned(),
        contents,
        byte_length: meta.len(),
        truncated,
    })
}

/// T3's `PROJECT_SEARCH_CONTENTS_MAX_LIMIT`.
pub const MAX_CONTENT_MATCHES: usize = 500;
const MAX_LINE_CHARS: usize = 512;

/// Git grep reads a whole file into memory before it can tell that it is binary, so files over
/// this size are left out (T3's `GIT_GREP_MAX_FILE_BYTES`).
const MAX_GREP_FILE_BYTES: u64 = 10 * 1024 * 1024;
/// Every file left out is an argument, and Windows caps a command line at 32,767 characters.
const MAX_GREP_EXCLUDE_CHARS: usize = 16_000;

/// Pathspecs that keep git grep away from huge files, the largest first when not all fit.
fn huge_file_excludes(root: &Path) -> Vec<String> {
    let paths = git_files(root).unwrap_or_else(|| walk_files(root));
    let mut huge: Vec<(u64, String)> = paths
        .into_iter()
        .filter_map(|path| {
            let meta = std::fs::symlink_metadata(root.join(&path)).ok()?;
            (meta.is_file() && meta.len() > MAX_GREP_FILE_BYTES).then_some((meta.len(), path))
        })
        .collect();
    huge.sort_unstable_by(|a, b| b.cmp(a));
    let mut room = MAX_GREP_EXCLUDE_CHARS;
    huge.into_iter()
        .map(|(_, path)| format!(":(exclude,literal){path}"))
        .take_while(|spec| {
            let fits = spec.len() < room;
            room = room.saturating_sub(spec.len() + 3);
            fits
        })
        .collect()
}

/// T3's `--max-count`: the matches one file may give.
const MAX_FILE_MATCHES: usize = 100;

/// Searches file contents as T3's fallback does (`git grep --untracked -I -n`, at most 100
/// matches a file), with git's own colour marks giving the match ranges.
pub fn search_contents(root: &Path, query: &str, options: ContentOptions) -> ContentSearch {
    if query.is_empty() {
        return ContentSearch::default();
    }
    let in_repo = std::process::Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success());
    let mut args: Vec<&str> = vec![
        "-c",
        "core.quotepath=off",
        "-c",
        "color.grep.match=bold red",
        // Each worker holds one whole file in memory.
        "-c",
        "grep.threads=4",
        "grep",
        "--color=always",
        "-I",
        "-n",
        "-z",
    ];
    args.push(if in_repo { "--untracked" } else { "--no-index" });
    if !options.case_sensitive {
        args.push("-i");
    }
    if options.whole_word {
        args.push("-w");
    }
    let excludes = huge_file_excludes(root);
    let run = |limit: &[&str], mode: &str, pattern: &str| {
        std::process::Command::new("git")
            .args(&args)
            .args(limit)
            .args([mode, "-e", pattern, "--", "."])
            .args(&excludes)
            .current_dir(root)
            .stdin(std::process::Stdio::null())
            .output()
    };
    let limit = MAX_FILE_MATCHES.to_string();
    let grep = |mode: &str, pattern: &str| {
        let out = run(&["-m", &limit], mode, pattern)?;
        // Git before 2.38 (Ubuntu 22.04, Debian 12's is newer) has no `-m`: a usage error.
        if out.status.code() == Some(129) {
            return run(&[], mode, pattern);
        }
        Ok(out)
    };
    let out = if options.regex {
        // Git hands a CRLF line over with its `\r`, so `$` needs to know that line ending. PCRE
        // takes such options only at the very start; a query that sets its own keeps it.
        let pattern = if query.starts_with("(*") {
            query.to_owned()
        } else {
            format!("(*ANYCRLF)(?m){query}")
        };
        grep("-P", &pattern).and_then(|out| {
            let message = String::from_utf8_lossy(&out.stderr);
            if message.contains("USE_LIBPCRE") || message.contains("Perl-compatible") {
                // This Git was built without PCRE.
                grep("-E", query)
            } else {
                Ok(out)
            }
        })
    } else {
        grep("-F", query)
    };
    let Ok(out) = out else {
        return ContentSearch::default();
    };
    // 1 is "no match"; 128 or more is a bad pattern or another failure.
    if out.status.code().is_some_and(|c| c > 1) {
        return ContentSearch {
            regex_error: options.regex,
            ..ContentSearch::default()
        };
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut matches = Vec::new();
    let mut truncated = false;
    let mut in_file = (String::new(), 0);
    for line in text.lines() {
        let mut fields = line.splitn(3, '\0');
        let (Some(path), Some(number), Some(content)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let path = strip_escapes(path);
        if in_file.0 != path {
            in_file = (path.clone(), 0);
        }
        in_file.1 += 1;
        if in_file.1 > MAX_FILE_MATCHES {
            continue;
        }
        if matches.len() == MAX_CONTENT_MATCHES {
            truncated = true;
            break;
        }
        let Ok(line_number) = strip_escapes(number).trim().parse::<usize>() else {
            continue;
        };
        let (line_content, match_ranges) = marked_ranges(content);
        matches.push(ContentMatch {
            path: path.trim_start_matches("./").to_owned(),
            line_number,
            line_content,
            match_ranges,
        });
    }
    ContentSearch {
        matches,
        truncated,
        regex_error: false,
    }
}

fn strip_escapes(text: &str) -> String {
    marked_ranges(text).0
}

/// Drops ANSI colour codes, returning the plain text (cut to 512 characters) and the ranges
/// git coloured as matches (between its bold-red mark and the reset after it).
fn marked_ranges(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut plain = String::new();
    let mut ranges = Vec::new();
    let mut open: Option<usize> = None;
    let mut chars = text.chars().peekable();
    let mut count = 0;
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            let mut code = String::new();
            for c in chars.by_ref() {
                if c == 'm' {
                    break;
                }
                code.push(c);
            }
            if code.contains("31") {
                open = Some(plain.len());
            } else if let Some(start) = open.take()
                && plain.len() > start
            {
                ranges.push((start, plain.len()));
            }
            continue;
        }
        if count == MAX_LINE_CHARS {
            break;
        }
        plain.push(c);
        count += 1;
    }
    if let Some(start) = open
        && plain.len() > start
    {
        ranges.push((start, plain.len()));
    }
    (plain, ranges)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_new_file_is_made_with_its_folders_and_stays_inside() {
        let dir = std::env::temp_dir().join(format!("ochre-create-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        assert_eq!(
            create_file(&dir, "docs/plans/plan.md", "# Plan").as_deref(),
            Ok("docs/plans/plan.md")
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("docs/plans/plan.md")).expect("read"),
            "# Plan"
        );
        assert!(create_file(&dir, "../escape.md", "x").is_err());
        assert!(create_file(&dir, "docs/", "x").is_err());
        assert!(create_file(&dir, "", "x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    fn entry(path: &str) -> Entry {
        Entry {
            path: path.into(),
            kind: EntryKind::File,
            ignored: false,
        }
    }

    #[test]
    fn scores_follow_t3() {
        assert_eq!(subsequence_score("main.rs", ""), Some(0));
        assert_eq!(subsequence_score("main.rs", "xyz"), None);
        // An exact prefix beats a scattered match.
        assert!(subsequence_score("main.rs", "main") < subsequence_score("my_admin.rs", "main"));
        assert_eq!(normalize_query("  @./Src/App "), "src/app");
    }

    #[test]
    fn file_names_rank_before_folders() {
        let entries = vec![
            entry("app/models/user.rs"),
            entry("src/user_view.rs"),
            entry("user.rs"),
            entry("docs/readme.md"),
        ];
        let found = search(&entries, "user", None, 10, false);
        let paths: Vec<&str> = found.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["user.rs", "app/models/user.rs", "src/user_view.rs"]);
        let with_slash = search(&entries, "src/u", None, 10, false);
        assert_eq!(with_slash.entries[0].path, "src/user_view.rs");
        let limited = search(&entries, "", None, 2, false);
        assert_eq!(limited.entries.len(), 2);
        assert!(limited.truncated);
    }

    #[test]
    fn a_repository_indexes_untracked_files_but_not_ignored_ones() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .expect("git");
        };
        git(&["init", "-q"]);
        std::fs::write(
            root.join(".gitignore"),
            "target/
",
        )
        .expect("write");
        std::fs::create_dir_all(root.join("target")).expect("mkdir");
        std::fs::create_dir_all(root.join("src")).expect("mkdir");
        std::fs::write(root.join("target/out.bin"), "x").expect("write");
        std::fs::write(root.join("src/new.rs"), "fn x() {}").expect("write");
        let (index, _) = build(root);
        let paths: Vec<&str> = index.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, [".gitignore", "src", "src/new.rs"]);
        let listed = list_dir(root, "").expect("list");
        let target = listed.iter().find(|e| e.path == "target").expect("target");
        assert!(target.ignored);
        let ignored = ignored_entries(root);
        assert_eq!(ignored.len(), 1);
        assert_eq!(ignored[0].path, "target");
        assert_eq!(ignored[0].kind, EntryKind::Directory);
    }

    #[test]
    fn content_search_finds_lines_and_marks_matches() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .output()
            .expect("git");
        std::fs::write(
            root.join("a.rs"),
            "fn main() {}
let Main = main;
",
        )
        .expect("write");
        let found = search_contents(root, "main", ContentOptions::default());
        let lines: Vec<(usize, &str)> = found
            .matches
            .iter()
            .map(|m| (m.line_number, m.line_content.as_str()))
            .collect();
        assert_eq!(lines, [(1, "fn main() {}"), (2, "let Main = main;")]);
        assert_eq!(found.matches[1].match_ranges, [(4, 8), (11, 15)]);
        let exact = search_contents(
            root,
            "Main",
            ContentOptions {
                case_sensitive: true,
                ..ContentOptions::default()
            },
        );
        assert_eq!(exact.matches.len(), 1);
        let bad = search_contents(
            root,
            "(",
            ContentOptions {
                regex: true,
                ..ContentOptions::default()
            },
        );
        assert!(bad.regex_error);
    }

    #[test]
    fn a_save_replaces_only_the_text_it_was_made_from() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        let file = root.join("notes.md");
        let disk = || std::fs::read_to_string(&file).expect("read");
        let save = |contents: &str, made_from: &str| {
            let texts = [ochre_wire::workspace::revision(made_from)];
            write_file(root, "notes.md", contents, Some(&texts))
        };
        let refused = Err(ReadError::Changed("notes.md".into()));

        // Line ends and a byte order mark are part of the text, exactly as `read_file` gave them.
        std::fs::write(&file, "\u{feff}one\r\n").expect("write");
        let read = read_file(root, "notes.md").expect("read").contents;
        assert_eq!(save("\u{feff}two\r\n", &read), Ok(()));
        assert_eq!(disk(), "\u{feff}two\r\n");

        std::fs::write(&file, "from an agent\n").expect("write");
        assert_eq!(save("three\n", "two\n"), refused);
        assert_eq!(disk(), "from an agent\n");
        // Somebody else, or a save whose answer got lost, already wrote this text.
        assert_eq!(save("from an agent\n", "two\n"), Ok(()));

        // Bytes that are no text any more are a change too.
        std::fs::write(&file, [0xff, 0xfe]).expect("write");
        assert_eq!(save("three\n", "from an agent\n"), refused);

        // The editor opens smaller files, but one can grow over that while somebody types.
        let large = "x".repeat(MAX_READ_BYTES + 1);
        std::fs::write(&file, &large).expect("write");
        assert_eq!(save("small\n", &large), Ok(()));

        // A deleted file is not an empty one, and only the person's decision brings it back.
        std::fs::remove_file(&file).expect("remove");
        assert_eq!(save("three\n", ""), refused);
        assert_eq!(save("three\n", "small\n"), refused);
        assert!(!file.exists());
        write_file(root, "notes.md", "mine\n", None).expect("decided");
        assert_eq!(disk(), "mine\n");
        // Created meanwhile where nothing was: the same question.
        assert_eq!(save("other\n", ""), refused);

        let left: Vec<_> = std::fs::read_dir(root).expect("dir").collect();
        assert_eq!(left.len(), 1, "no temporary file stays: {left:?}");
    }

    #[test]
    fn of_saves_made_from_the_same_text_at_once_one_lands() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        for round in 0..20 {
            std::fs::write(root.join("a.txt"), "base").expect("write");
            let texts = [ochre_wire::workspace::revision("base")];
            let landed: Vec<String> = std::thread::scope(|scope| {
                let saves: Vec<_> = (0..8)
                    .map(|n| {
                        let texts = &texts;
                        scope.spawn(move || {
                            let mine = format!("{round}:{n}");
                            // Two spellings of one file share its lock.
                            let name = if n % 2 == 0 { "a.txt" } else { "./a.txt" };
                            write_file(root, name, &mine, Some(texts)).map(|()| mine)
                        })
                    })
                    .collect();
                saves
                    .into_iter()
                    .filter_map(|save| save.join().expect("join").ok())
                    .collect()
            });
            assert_eq!(landed.len(), 1, "{landed:?}");
            let disk = std::fs::read_to_string(root.join("a.txt")).expect("read");
            assert_eq!(disk, landed[0]);
        }
    }

    #[test]
    fn reads_stay_inside_and_refuse_binaries() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).expect("mkdir");
        std::fs::write(root.join("src/a.txt"), "hello").expect("write");
        std::fs::write(root.join("bin.dat"), [1u8, 0, 2]).expect("write");
        assert_eq!(
            write_file(root, "../out.txt", "x", None).expect_err("outside"),
            ReadError::OutsideRoot
        );
        std::fs::write(root.join("src/a.txt"), "hello").expect("write");
        let read = read_file(root, "src/a.txt").expect("read");
        assert_eq!(read.contents, "hello");
        assert!(!read.truncated);
        assert_eq!(
            read_file(root, "bin.dat").expect_err("must fail"),
            ReadError::Binary
        );
        assert_eq!(
            read_file(root, "../x").expect_err("must fail"),
            ReadError::OutsideRoot
        );
        assert_eq!(
            read_file(root, "src").expect_err("must fail"),
            ReadError::NotAFile
        );
        assert_eq!(
            read_file(root, "nope.txt")
                .expect_err("must fail")
                .to_string(),
            "'nope.txt' does not exist."
        );
        let listed = list_dir(root, "").expect("list");
        let names: Vec<&str> = listed.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(names, ["src", "bin.dat"]);
        let (index, _) = build(root);
        assert!(index.iter().any(|e| e.path == "src/a.txt"));
        assert!(
            index
                .iter()
                .any(|e| e.path == "src" && e.kind == EntryKind::Directory)
        );
    }

    #[test]
    fn a_dotfile_query_keeps_its_dot() {
        for (query, wanted) in [
            (".env", ".env"),
            ("@.github/w", ".github/w"),
            ("./src", "src"),
            ("../../src", "src"),
            ("@/src", "src"),
            (".", ""),
            ("..", ""),
            ("...x", "...x"),
        ] {
            assert_eq!(normalize_query(query), wanted, "{query}");
        }
    }

    #[test]
    fn a_line_end_matches_in_a_windows_file() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        std::fs::write(root.join("dos.txt"), "let a = 1;\r\nlet b = 2; // x\r\n").expect("write");
        std::fs::write(root.join("unix.txt"), "let c = 3;\n").expect("write");
        for repo in [false, true] {
            if repo {
                std::process::Command::new("git")
                    .args(["init", "-q"])
                    .current_dir(root)
                    .output()
                    .expect("git");
            }
            let regex = |query: &str| {
                search_contents(
                    root,
                    query,
                    ContentOptions {
                        regex: true,
                        ..Default::default()
                    },
                )
            };
            let found = regex(r";$");
            let mut lines: Vec<(&str, usize)> = found
                .matches
                .iter()
                .map(|m| (m.path.as_str(), m.line_number))
                .collect();
            lines.sort_unstable();
            assert_eq!(lines, [("dos.txt", 1), ("unix.txt", 1)]);
            let dos = found
                .matches
                .iter()
                .find(|m| m.path == "dos.txt")
                .expect("dos");
            assert_eq!(dos.line_content, "let a = 1;");
            assert_eq!(dos.match_ranges, [(9, 10)]);
            assert!(regex("(").regex_error);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_saved_file_keeps_its_mode_and_a_link_stays_one() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = ochre_testdir::tempdir().expect("a folder");
        let script = dir.path().join("run.sh");
        std::fs::write(&script, "old").expect("write");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o750)).expect("mode");
        std::os::unix::fs::symlink("run.sh", dir.path().join("link")).expect("link");
        write_file(dir.path(), "link", "new", None).expect("saved");
        let mode = std::fs::metadata(&script).expect("there").permissions();
        assert_eq!(mode.mode() & 0o777, 0o750);
        assert_eq!(std::fs::read_to_string(&script).expect("read"), "new");
        assert!(dir.path().join("link").is_symlink());
    }

    #[test]
    fn one_file_gives_at_most_a_hundred_matches_with_any_git() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("a.txt"), "needle\n".repeat(300)).expect("write");
        std::fs::write(dir.path().join("b.txt"), "needle\n").expect("write");
        let found = search_contents(dir.path(), "needle", ContentOptions::default());
        let of = |name: &str| found.matches.iter().filter(|m| m.path == name).count();
        assert_eq!((of("a.txt"), of("b.txt")), (100, 1));
    }

    #[test]
    fn content_search_leaves_huge_files_out() {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path();
        let mut big = b"needle\n".to_vec();
        big.resize(10 * 1024 * 1024 + 1, b' ');
        std::fs::write(root.join("big [1].txt"), &big).expect("write");
        std::fs::write(root.join("small.txt"), "needle\n").expect("write");
        for repo in [false, true] {
            if repo {
                std::process::Command::new("git")
                    .args(["init", "-q"])
                    .current_dir(root)
                    .output()
                    .expect("git");
            }
            let found = search_contents(root, "needle", ContentOptions::default());
            let paths: Vec<&str> = found.matches.iter().map(|m| m.path.as_str()).collect();
            assert_eq!(paths, ["small.txt"], "in a repository: {repo}");
        }
    }
}
