//! What rarely changes about a checkout: where its repository is, its settings, and its refs.
//!
//! Starting Git takes far longer than any of these answers, on Windows above all. So Git is asked
//! once where the repository is and what is configured, and that is kept for as long as the files
//! it came from stay as they were. Refs are read from their files each time.
//!
//! Every function gives `None` for what cannot be told from here, and the caller then asks Git.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::process::{git, os_args};

/// A settings file outside the known places can appear without a trace here.
const KEPT_FOR: Duration = Duration::from_secs(10 * 60);
const MAX_CHECKOUTS: usize = 256;

type Signature = Option<(SystemTime, u64)>;

pub(crate) struct Facts {
    /// The nearest `.git` above the folder, and what it says when it is a file.
    dot_git: PathBuf,
    pointer: Option<String>,
    /// Settings can depend on the branch (`includeIf "onbranch:…"`).
    head: String,
    files: Vec<(PathBuf, Signature)>,
    read_at: Instant,
    pub(crate) prefix: String,
    pub(crate) git_dir: PathBuf,
    pub(crate) common_dir: PathBuf,
    pub(crate) top_level: PathBuf,
    /// In Git's order, where the last one of a name counts.
    config: Vec<(String, Option<String>)>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ref {
    Symbolic(String),
    Commit(String),
}

/// The facts of the checkout `cwd` is in.
pub(crate) fn of(cwd: &Path) -> Option<Arc<Facts>> {
    static KNOWN: OnceLock<Mutex<HashMap<PathBuf, Arc<Facts>>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Mutex::default);
    let lock = || known.lock().unwrap_or_else(|e| e.into_inner());

    let dot_git = nearest_dot_git(cwd)?;
    let before = lock().get(cwd).cloned();
    if let Some(facts) = before.filter(|facts| facts.hold(&dot_git)) {
        return Some(facts);
    }
    let (facts, keep) = Facts::read(cwd, dot_git)?;
    let facts = Arc::new(facts);
    let mut known = lock();
    if keep {
        if known.len() >= MAX_CHECKOUTS {
            known.retain(|_, facts| facts.read_at.elapsed() < KEPT_FOR);
        }
        if known.len() >= MAX_CHECKOUTS {
            known.clear();
        }
        known.insert(cwd.to_path_buf(), facts.clone());
    } else {
        known.remove(cwd);
    }
    Some(facts)
}

fn nearest_dot_git(cwd: &Path) -> Option<PathBuf> {
    if !cwd.is_absolute() {
        return None;
    }
    cwd.ancestors()
        .map(|dir| dir.join(".git"))
        .find(|dot_git| dot_git.exists())
}

fn signature(file: &Path) -> Signature {
    let meta = fs::metadata(file).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn homes() -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .collect();
    homes.dedup();
    homes
}

impl Facts {
    fn read(cwd: &Path, dot_git: PathBuf) -> Option<(Self, bool)> {
        let started = SystemTime::now();
        let pointer = if dot_git.is_file() {
            Some(fs::read_to_string(&dot_git).ok()?)
        } else {
            None
        };
        // Where settings usually are, seen before Git reads them.
        let mut usual = Vec::new();
        for home in homes() {
            usual.push(home.join(".gitconfig"));
            usual.push(home.join(".config/git/config"));
        }
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
            usual.push(PathBuf::from(xdg).join("git/config"));
        }
        usual.extend(std::env::var_os("GIT_CONFIG_GLOBAL").map(PathBuf::from));
        if pointer.is_none() {
            usual.push(dot_git.join("config"));
            usual.push(dot_git.join("config.worktree"));
        }
        let mut files: Vec<(PathBuf, Signature)> = usual
            .into_iter()
            .map(|file| {
                let seen = signature(&file);
                (file, seen)
            })
            .collect();

        let place = || {
            let args = os_args(&[
                "rev-parse",
                "--is-inside-work-tree",
                "--show-prefix",
                "--path-format=absolute",
                "--git-common-dir",
                "--git-dir",
                "--show-toplevel",
            ]);
            git(cwd, &args, &[], None, false)
        };
        let settings = || {
            let args = os_args(&["config", "--list", "--show-origin", "-z"]);
            git(cwd, &args, &[], None, false)
        };
        let (place, settings) = std::thread::scope(|scope| {
            let settings = scope.spawn(settings);
            (place(), crate::diff::joined(settings))
        });
        let place = String::from_utf8(place.ok()?.stdout).ok()?;
        let mut lines = place.lines();
        if lines.next() != Some("true") {
            return None;
        }
        let prefix = lines.next()?.to_owned();
        let common_dir = PathBuf::from(lines.next()?);
        let git_dir = PathBuf::from(lines.next()?);
        let top_level = PathBuf::from(lines.next()?);
        let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;

        let settings = String::from_utf8(settings.ok()?.stdout).ok()?;
        let mut config = Vec::new();
        let mut more = BTreeSet::from([common_dir.join("config"), git_dir.join("config.worktree")]);
        let mut fields = settings.split('\0');
        while let (Some(origin), Some(entry)) = (fields.next(), fields.next()) {
            let (key, value) = match entry.split_once('\n') {
                Some((key, value)) => (key, Some(value)),
                None => (entry, None),
            };
            if let Some(file) = origin.strip_prefix("file:") {
                let file = top_level.join(file);
                let includes = key == "include.path"
                    || key.starts_with("includeif.") && key.ends_with(".path");
                if includes && let Some(path) = value {
                    // It may be missing now, and count once it is there.
                    match path.strip_prefix("~/") {
                        Some(rest) => more.extend(homes().iter().map(|home| home.join(rest))),
                        None => more.extend(file.parent().map(|dir| dir.join(path))),
                    }
                }
                more.insert(file);
            }
            config.push((key.to_owned(), value.map(str::to_owned)));
        }
        // What was seen before must be as it was; what was not must be older than the question.
        let mut keep = files.iter().all(|(file, seen)| signature(file) == *seen);
        for file in more {
            if files.iter().any(|(known, _)| *known == file) {
                continue;
            }
            let seen = signature(&file);
            keep &= seen.is_none_or(|(at, _)| {
                started
                    .duration_since(at)
                    .is_ok_and(|age| age > Duration::from_secs(2))
            });
            files.push((file, seen));
        }
        let facts = Self {
            dot_git,
            pointer,
            head,
            files,
            read_at: Instant::now(),
            prefix,
            git_dir,
            common_dir,
            top_level,
            config,
        };
        Some((facts, keep))
    }

    fn hold(&self, dot_git: &Path) -> bool {
        self.dot_git == dot_git
            && self.read_at.elapsed() < KEPT_FOR
            && fs::read_to_string(self.git_dir.join("HEAD")).is_ok_and(|head| head == self.head)
            && (self.pointer.is_none() || fs::read_to_string(dot_git).ok() == self.pointer)
            && self
                .files
                .iter()
                .all(|(file, seen)| signature(file) == *seen)
    }

    /// The value of a setting, as `git config --get` prints it.
    pub(crate) fn value(&self, key: &str) -> Option<&str> {
        let key = normal(key);
        self.config
            .iter()
            .rfind(|(name, _)| *name == key)
            .map(|(_, value)| value.as_deref().unwrap_or_default())
    }

    /// A setting that is on or off; `None` for anything else, a missing one included.
    pub(crate) fn is_on(&self, key: &str) -> Option<bool> {
        let key = normal(key);
        let (_, value) = self.config.iter().rfind(|(name, _)| *name == key)?;
        let Some(value) = value else {
            return Some(true);
        };
        match value.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Some(true),
            "false" | "no" | "off" | "0" | "" => Some(false),
            _ => None,
        }
    }

    pub(crate) fn settings(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.config
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_deref()))
    }

    /// The remotes in Git's order.
    pub(crate) fn remotes(&self) -> Option<Vec<String>> {
        // Two older ways to write a remote down.
        for old in ["remotes", "branches"] {
            let mut entries = fs::read_dir(self.common_dir.join(old))
                .into_iter()
                .flatten();
            if entries.next().is_some() {
                return None;
            }
        }
        let names: BTreeSet<&str> = self
            .config
            .iter()
            .filter_map(|(key, _)| Some(key.strip_prefix("remote.")?.rsplit_once('.')?.0))
            .filter(|name| !name.starts_with('/'))
            .collect();
        Some(names.into_iter().map(str::to_owned).collect())
    }

    /// `HEAD`, a branch or a remote's branch: `Some(None)` when there is no such ref.
    pub(crate) fn read_ref(&self, name: &str) -> Option<Option<Ref>> {
        let known = name == "HEAD"
            || ["refs/heads/", "refs/remotes/"]
                .iter()
                .any(|kind| name.strip_prefix(kind).is_some_and(|n| !n.is_empty()));
        let odd = |c: char| c.is_control() || " ~^:?*[\\".contains(c);
        if !known
            || name.contains(odd)
            || name.contains("..")
            || name.contains("//")
            || name.ends_with(['/', '.'])
            || self
                .value("extensions.refstorage")
                .is_some_and(|s| s != "files")
        {
            return None;
        }
        if name == "HEAD" {
            return Some(Some(parse_ref(
                &fs::read_to_string(self.git_dir.join(name)).ok()?,
            )?));
        }
        let file = self.common_dir.join(name);
        let loose = || -> Option<Option<Ref>> {
            match fs::read_to_string(&file) {
                Ok(text) => Some(Some(parse_ref(&text)?)),
                Err(e) if e.kind() == ErrorKind::NotFound || file.is_dir() => Some(None),
                // A branch `a` where a branch `a/b` is asked for.
                Err(e) if e.kind() == ErrorKind::NotADirectory => Some(None),
                Err(_) => None,
            }
        };
        if let Some(found) = loose()? {
            return Some(Some(found));
        }
        if let Some(found) = self.packed(name)? {
            return Some(Some(found));
        }
        // It may have moved from the one place to the other in between.
        loose()
    }

    fn packed(&self, name: &str) -> Option<Option<Ref>> {
        let text = match fs::read(self.common_dir.join("packed-refs")) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Some(None),
            Err(_) => return None,
        };
        let line = text.split(|byte| *byte == b'\n').find(|line| {
            line.strip_suffix(name.as_bytes())
                .is_some_and(|rest| rest.ends_with(b" ") && !rest.starts_with(b"#"))
        });
        match line {
            Some(line) => {
                let line = std::str::from_utf8(line).ok()?;
                Some(Some(parse_ref(line.split_once(' ')?.0)?))
            }
            None => Some(None),
        }
    }

    /// The commit HEAD is at: `Some(None)` on an unborn branch.
    pub(crate) fn head_commit(&self) -> Option<Option<String>> {
        let mut name = "HEAD".to_owned();
        for _ in 0..5 {
            match self.read_ref(&name)? {
                Some(Ref::Symbolic(next)) => name = next,
                Some(Ref::Commit(commit)) => return Some(Some(commit)),
                None => return Some(None),
            }
        }
        None
    }

    /// Whether the repository has worktrees besides its main one.
    pub(crate) fn has_worktrees(&self) -> bool {
        fs::read_dir(self.common_dir.join("worktrees"))
            .is_ok_and(|mut entries| entries.next().is_some())
    }
}

/// Git keeps the case of a key's middle part only.
fn normal(key: &str) -> String {
    let Some((section, rest)) = key.split_once('.') else {
        return key.to_ascii_lowercase();
    };
    let section = section.to_ascii_lowercase();
    match rest.rsplit_once('.') {
        Some((middle, name)) => format!("{section}.{middle}.{}", name.to_ascii_lowercase()),
        None => format!("{section}.{}", rest.to_ascii_lowercase()),
    }
}

fn parse_ref(text: &str) -> Option<Ref> {
    let text = text.trim_end();
    if let Some(name) = text.strip_prefix("ref:") {
        return Some(Ref::Symbolic(name.trim_start().to_owned()));
    }
    let hex = matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit());
    hex.then(|| Ref::Commit(text.to_owned()))
}

/// Answers that hold for good, such as the tree of a commit: the newest few of them.
pub(crate) struct Lasting(OnceLock<Mutex<HashMap<String, Arc<Vec<u8>>>>>);

impl Lasting {
    const MAX: usize = 512;
    const MAX_BYTES: usize = 256 * 1024;

    pub(crate) const fn new() -> Self {
        Self(OnceLock::new())
    }

    /// The kept answer to `args`, whose object ids are complete, or Git's.
    pub(crate) fn ask(
        &self,
        cwd: &Path,
        args: &[OsString],
    ) -> Result<Arc<Vec<u8>>, crate::CheckpointError> {
        let kept = self.0.get_or_init(Mutex::default);
        let key = format!("{}\0{args:?}", cwd.display());
        let lock = || kept.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(answer) = lock().get(&key) {
            return Ok(answer.clone());
        }
        let answer = Arc::new(git(cwd, args, &[], None, false)?.stdout);
        if answer.len() <= Self::MAX_BYTES {
            let mut kept = lock();
            if kept.len() >= Self::MAX {
                kept.clear();
            }
            kept.insert(key, answer.clone());
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) -> String {
        git(
            dir,
            &os_args(args),
            &crate::process::identity_env(),
            None,
            true,
        )
        .expect("git")
        .text()
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("dir");
        run(dir.path(), &["init", "-q", "-b", "main"]);
        run(dir.path(), &["commit", "-q", "--allow-empty", "-m", "one"]);
        dir
    }

    /// Every answer read from files is the one Git gives, after each change.
    #[test]
    fn the_answers_are_gits() {
        let dir = repo();
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).expect("sub");
        let same = |cwd: &Path| {
            let facts = of(cwd).expect("facts");
            assert_eq!(facts.prefix, run(cwd, &["rev-parse", "--show-prefix"]));
            assert_eq!(
                facts.head_commit().expect("told").unwrap_or_default(),
                run(cwd, &["rev-parse", "-q", "--verify", "HEAD"])
            );
            let head = match facts.read_ref("HEAD").expect("told") {
                Some(Ref::Symbolic(name)) => name,
                _ => String::new(),
            };
            assert_eq!(head, run(cwd, &["symbolic-ref", "-q", "HEAD"]));
            assert_eq!(
                facts.remotes().expect("told").join("\n"),
                run(cwd, &["remote"])
            );
            for name in [
                "refs/heads/main",
                "refs/heads/a",
                "refs/heads/a/b",
                "refs/heads/gone",
            ] {
                let there = facts.read_ref(name).expect("told").is_some();
                let git_says = run(cwd, &["show-ref", "--verify", name]);
                assert_eq!(there, !git_says.is_empty(), "{name}");
            }
            for key in [
                "branch.A.Mixed.pushRemote",
                "core.bare",
                "remote.pushDefault",
            ] {
                let value = facts.value(key).unwrap_or_default();
                assert_eq!(value, run(cwd, &["config", "--get", key]), "{key}");
            }
            assert_eq!(
                facts.has_worktrees(),
                run(cwd, &["worktree", "list"]).lines().count() > 1
            );
        };
        let main = dir.path().to_path_buf();
        same(&main);
        for change in [
            &["branch", "a/b"][..],
            &["pack-refs", "--all"],
            &["config", "Branch.A.Mixed.PushRemote", "Fork"],
            &["remote", "add", "zeta", "https://example.invalid/z"],
            &["remote", "add", "alpha", "https://example.invalid/a"],
            &["commit", "-q", "--allow-empty", "-m", "two"],
            &["switch", "-q", "a/b"],
            &["checkout", "-q", "--detach"],
            &["worktree", "add", "-q", "other-tree", "main"],
            &["switch", "-q", "--orphan", "fresh"],
        ] {
            run(&main, change);
            same(&main);
            if sub.exists() {
                same(&sub);
            }
        }
        same(&main.join("other-tree"));
    }

    #[test]
    fn an_included_file_counts_once_it_is_there() {
        let dir = repo();
        let extra = dir.path().join("extra");
        run(dir.path(), &["config", "include.path", "../extra"]);
        assert_eq!(of(dir.path()).expect("facts").value("ochre.test"), None);
        fs::write(&extra, "[ochre]\n\ttest = 1\n\ton\n").expect("write");
        let facts = of(dir.path()).expect("facts");
        assert_eq!(facts.value("ochre.test"), Some("1"));
        assert_eq!(facts.is_on("ochre.on"), Some(true));
    }

    #[test]
    fn a_folder_without_a_repository_has_no_facts() {
        let dir = repo();
        let inner = dir.path().join("inner");
        fs::create_dir(&inner).expect("inner");
        assert_eq!(of(&inner).expect("facts").prefix, "inner/");
        run(&inner, &["init", "-q", "-b", "other"]);
        let facts = of(&inner).expect("facts");
        assert_eq!(facts.prefix, "");
        assert_eq!(facts.head_commit(), Some(None));
        fs::remove_dir_all(inner.join(".git")).expect("remove");
        assert_eq!(of(&inner).expect("facts").prefix, "inner/");
    }
}
