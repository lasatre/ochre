//! The scratch index of a folder's last snapshot, kept for its next one (T3 #42476).
//!
//! `git add` trusts the size and times an index holds for a file, so only what changed since is
//! read again; a rebuilt index makes it read every untracked file, build output included. T3 keeps
//! one index per thread. A folder's threads see the same files, so here they share one, and a new
//! thread starts fast too.
//!
//! [`claim`] makes the kept index hold what `read-tree <seed>` would, plus files `git add` would
//! come to anyway. Whatever is in doubt leaves the index, which only costs reading it again.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::error::CheckpointError;
use crate::process::{RepoInfo, TempIndex, git, index_config_args, os_args};

const DIRECTORY: &str = "ochre-checkpoint-indexes";
/// The indexes of folders nobody works in any more go by age and number.
const IDLE: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const MAX_INDEXES: usize = 32;
/// The settings that decide which blob a file becomes.
const CONVERSION_CORE: &str = "autocrlf|eol|filemode|symlinks|ignorecase|precomposeunicode|checkstat|trustctime|ignorestat|attributesfile|checkroundtripencoding";

/// The settings [`CONVERSION_CORE`] and every filter's, as `git config --null` prints them.
fn conversion_config(workspace: &Path) -> Result<Vec<u8>, CheckpointError> {
    let Some(facts) = crate::facts::of(workspace) else {
        let pattern = format!(r"^(core\.({CONVERSION_CORE})|filter\..*)$");
        let query = os_args(&["config", "--null", "--get-regexp", &pattern]);
        return Ok(git(workspace, &query, &[], None, true)?.stdout);
    };
    let decides = |key: &str| {
        key.starts_with("filter.")
            || key
                .strip_prefix("core.")
                .is_some_and(|name| CONVERSION_CORE.split('|').any(|n| n == name))
    };
    let mut out = String::new();
    for (key, value) in facts.settings().filter(|(key, _)| decides(key)) {
        out.push_str(key);
        if let Some(value) = value {
            out.push('\n');
            out.push_str(value);
        }
        out.push('\0');
    }
    Ok(out.into_bytes())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Meta {
    workspace: String,
    tree: String,
    fingerprint: String,
}

/// Where a folder's index is kept, and the rules its files are converted by now.
pub(crate) struct KeptIndex {
    directory: PathBuf,
    workspace: String,
    top_level: PathBuf,
    prefix: String,
    fingerprint: String,
}

/// A kept index that was made to hold a seed.
pub(crate) struct Claimed {
    /// The tree it was kept with.
    pub(crate) tree: String,
    blobs: Vec<String>,
    /// The kept index's file, where the claimed one is a plain copy of it.
    kept: Option<PathBuf>,
}

impl Claimed {
    /// The tree `index` stands for, where staging found nothing to change in it.
    pub(crate) fn unchanged_tree(&self, index: &TempIndex) -> Option<&str> {
        let kept = fs::read(self.kept.as_ref()?).ok()?;
        (fs::read(index.path()).ok()? == kept).then_some(self.tree.as_str())
    }
}

impl KeptIndex {
    pub(crate) fn locate(workspace: &Path, info: &RepoInfo) -> Result<Self, CheckpointError> {
        let name = workspace.to_string_lossy().into_owned();
        Ok(Self {
            directory: info
                .common_dir
                .join(DIRECTORY)
                .join(format!("{:016x}", fnv1a(name.as_bytes()))),
            workspace: name,
            fingerprint: fingerprint(workspace, info)?,
            top_level: info.top_level.clone(),
            prefix: info.prefix.clone(),
        })
    }

    /// Copies the kept index to `index` and makes it hold what `read-tree <seed>` would. `None`
    /// when it has to be rebuilt.
    pub(crate) fn claim(&self, seed: &str, index: &TempIndex) -> Option<Claimed> {
        let meta: Meta =
            serde_json::from_slice(&fs::read(self.directory.join("meta.json")).ok()?).ok()?;
        if meta.workspace != self.workspace || meta.fingerprint != self.fingerprint {
            return None;
        }
        let kept = self.directory.join(format!("index.{}", meta.tree));
        // Git reads a file again when it is not older than the index, so the copy keeps its age.
        let written = fs::metadata(&kept).and_then(|m| m.modified()).ok()?;
        fs::copy(&kept, index.path()).ok()?;
        set_modified(index.path(), written).ok()?;
        let (blobs, as_kept) = self.reseed(&meta.tree, seed, index, written)?;
        Some(Claimed {
            tree: meta.tree,
            blobs,
            kept: as_kept.then_some(kept),
        })
    }

    /// Whether the objects a claimed index counts on are there: one whose checkpoint was deleted
    /// may have been collected since.
    pub(crate) fn has_objects(&self, claimed: &Claimed) -> bool {
        let mut ask: String = claimed.blobs.iter().map(|b| format!("{b}\n")).collect();
        ask.push_str(&claimed.tree);
        ask.push('\n');
        let check = os_args(&["cat-file", "--batch-check=%(objectname) %(objecttype)"]);
        let local = [("GIT_NO_LAZY_FETCH", OsString::from("1"))];
        let asked = git(
            &self.top_level,
            &check,
            &local,
            Some(ask.into_bytes()),
            false,
        );
        let Ok(out) = asked.map(|out| out.text()) else {
            return false;
        };
        let present: HashSet<&str> = out
            .lines()
            .filter_map(|line| line.trim_end().strip_suffix(" blob"))
            .collect();
        let tree = format!("{} tree", claimed.tree);
        out.lines().any(|line| line.trim_end() == tree)
            && claimed.blobs.iter().all(|b| present.contains(b.as_str()))
    }

    /// The blobs `index` now counts on, and whether it is still the kept one, byte for byte.
    fn reseed(
        &self,
        tree: &str,
        seed: &str,
        index: &TempIndex,
        written: SystemTime,
    ) -> Option<(Vec<String>, bool)> {
        static DIFFS: crate::facts::Lasting = crate::facts::Lasting::new();
        if tree == seed {
            return Some((Vec::new(), true));
        }
        let run =
            |args: Vec<OsString>,
             env: &[(&'static str, OsString)],
             stdin: Option<Vec<u8>>,
             any: bool| { git(&self.top_level, &args, env, stdin, any).ok() };
        let mut diff = os_args(&["diff-tree", "-r", "-z", "--raw"]);
        diff.extend(os_args(&["--no-abbrev", "--no-renames", tree, seed]));
        let diff = DIFFS.ask(&self.top_level, &diff).ok()?;
        // Records are ":<old mode> <new mode> <old oid> <new oid> <status> NUL <path> NUL". A name
        // that is not text cannot be handed back to Git from here.
        let listed = std::str::from_utf8(&diff).ok()?;
        let mut fields = listed.split('\0');
        let (mut drop, mut reset) = (Vec::new(), Vec::new());
        let mut untracked = Vec::new();
        let mut kept = HashSet::new();
        while let (Some(record), Some(path)) = (fields.next(), fields.next()) {
            let mut parts = record.strip_prefix(':')?.split(' ');
            let (old_mode, new_mode) = (parts.next()?, parts.next()?);
            let (old_oid, new_oid) = (parts.next()?, parts.next()?);
            let (added, gone) = (old_mode == "000000", new_mode == "000000");
            if gone && path.starts_with(&self.prefix) && old_mode != "160000" {
                untracked.push((path, old_oid));
            } else if gone {
                drop.push((path, old_oid));
            } else if added || old_mode != new_mode || !path.starts_with(&self.prefix) {
                reset.push(format!("{new_mode} {new_oid}\t{path}\0"));
            } else if old_mode != "160000" {
                kept.insert(old_oid);
            }
        }

        if !untracked.is_empty() {
            // `./` keeps a leading `:` from reading as pathspec magic.
            let paths: String = untracked.iter().map(|(p, _)| format!("./{p}\0")).collect();
            let check = os_args(&["check-ignore", "--no-index", "-z", "--stdin"]);
            let out = run(check, &[], Some(paths.into_bytes()), true)?;
            if !(0..=1).contains(&out.code) {
                return None;
            }
            let out = String::from_utf8(out.stdout).ok()?;
            let ignored: HashSet<&str> = out
                .split('\0')
                .map(|path| path.strip_prefix("./").unwrap_or(path))
                .collect();
            let mut disk = Disk::new(&self.top_level);
            for (path, oid) in untracked {
                if ignored.contains(path) || !disk.has(path) {
                    drop.push((path, oid));
                } else {
                    kept.insert(oid);
                }
            }
        }

        let as_kept = drop.is_empty() && reset.is_empty();
        if !as_kept {
            // What leaves goes first: a folder may have become a file of its name.
            let mut lines: String = drop
                .iter()
                .map(|(path, oid)| format!("0 {oid}\t{path}\0"))
                .collect();
            lines.extend(reset);
            let mut update = index_config_args();
            update.extend(os_args(&["update-index", "-z", "--index-info"]));
            run(update, &index.env(), Some(lines.into_bytes()), false)?;
            set_modified(index.path(), written).ok()?;
        }
        Some((kept.into_iter().map(str::to_owned).collect(), as_kept))
    }

    /// Whether a `.gitattributes` differs between the trees: Git converts a file it does not read
    /// again by the rules of its last reading.
    pub(crate) fn attributes_changed(&self, before: &str, now: &str) -> bool {
        if before == now {
            return false;
        }
        let mut diff = os_args(&["diff-tree", "-r", "--name-only", "--no-renames", before]);
        diff.extend(os_args(&[now, "--", ":(top,glob)**/.gitattributes"]));
        git(&self.top_level, &diff, &[], None, false).map_or(true, |out| !out.stdout.is_empty())
    }

    /// Keeps `index`, which wrote `tree`. Failing only makes the next snapshot slow.
    pub(crate) fn save(&self, index: &TempIndex, tree: &str) {
        let _ = self.try_save(index, tree);
        self.sweep();
    }

    fn try_save(&self, index: &TempIndex, tree: &str) -> std::io::Result<()> {
        fs::create_dir_all(&self.directory)?;
        // Named by its tree, so two snapshots at once never pair one's index with the other's meta.
        let name = format!("index.{tree}");
        fs::rename(index.path(), self.directory.join(&name))?;
        let meta = serde_json::to_vec(&Meta {
            workspace: self.workspace.clone(),
            tree: tree.to_owned(),
            fingerprint: self.fingerprint.clone(),
        })?;
        let draft = index.path().with_extension("meta");
        fs::write(&draft, meta)?;
        fs::rename(&draft, self.directory.join("meta.json"))
            .inspect_err(|_| drop(fs::remove_file(&draft)))?;
        for entry in fs::read_dir(&self.directory)?.flatten() {
            let other = entry.file_name();
            let other = other.to_string_lossy();
            if other.starts_with("index.") && other != name.as_str() {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    fn sweep(&self) {
        let Some(root) = self.directory.parent() else {
            return;
        };
        let used = |dir: &Path| {
            fs::metadata(dir.join("meta.json"))
                .or_else(|_| fs::metadata(dir))
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH)
        };
        let mut others: Vec<(SystemTime, PathBuf)> = fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| *path != self.directory)
            .map(|path| (used(&path), path))
            .collect();
        others.sort_by_key(|other| std::cmp::Reverse(other.0));
        for (at, (used, path)) in others.into_iter().enumerate() {
            if at + 1 >= MAX_INDEXES || used.elapsed().is_ok_and(|age| age > IDLE) {
                let _ = fs::remove_dir_all(path);
            }
        }
    }
}

/// Fills `index` with `seed`, taking over from the user's own index what it knows of files that did
/// not change, so that a first snapshot does not read every tracked file. `None` leaves nothing.
pub(crate) fn from_users(workspace: &Path, seed: &str, index: &TempIndex) -> Option<()> {
    let filled = fill_from_users(workspace, seed, index);
    if filled.is_none() {
        let _ = fs::remove_file(index.path());
    }
    filled
}

fn fill_from_users(workspace: &Path, seed: &str, index: &TempIndex) -> Option<()> {
    let run = |args: &[&str], stdin: Option<Vec<u8>>| {
        let mut all = index_config_args();
        all.extend(os_args(args));
        git(workspace, &all, &index.env(), stdin, false).ok()
    };
    let users = match crate::facts::of(workspace) {
        Some(facts) => facts.git_dir.join("index"),
        None => {
            let find = os_args(&["rev-parse", "--path-format=absolute", "--git-path", "index"]);
            git(workspace, &find, &[], None, false).ok()?.text().into()
        }
    };
    let written = fs::metadata(&users).and_then(|m| m.modified()).ok()?;
    fs::copy(&users, index.path()).ok()?;
    run(&["read-tree", "--reset", seed], None)?;
    // Files the user told Git not to look at (`--assume-unchanged`, `--skip-worktree`) would hide
    // their edits here too: they go back in without the flag.
    let listed = run(&["ls-files", "--full-name", "--stage", "-v", "-z"], None)?;
    let mut flagged = Vec::new();
    for entry in listed.stdout.split(|byte| *byte == 0) {
        let [tag, b' ', rest @ ..] = entry else {
            continue;
        };
        if tag.is_ascii_lowercase() || *tag == b'S' {
            if rest.starts_with(b"160000 ") {
                return None;
            }
            flagged.extend_from_slice(rest);
            flagged.push(0);
        }
    }
    if !flagged.is_empty() {
        run(&["update-index", "-z", "--index-info"], Some(flagged))?;
    }
    set_modified(index.path(), written).ok()
}

/// What is on disk under exactly the names an index holds. A name that differs in case is another
/// file to a rebuilt index, a repository in a folder is one entry to it, and a link is no folder.
struct Disk<'a> {
    top_level: &'a Path,
    /// Each folder's entries, and whether each is a folder; `None` for a repository of its own.
    folders: HashMap<String, Option<HashMap<OsString, bool>>>,
}

impl<'a> Disk<'a> {
    fn new(top_level: &'a Path) -> Self {
        let folders = HashMap::from([(String::new(), Some(list(top_level)))]);
        Self { top_level, folders }
    }

    fn has(&mut self, path: &str) -> bool {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        self.folder(folder)
            .is_some_and(|names| names.get(OsString::from(name).as_os_str()) == Some(&false))
    }

    fn folder(&mut self, path: &str) -> Option<&HashMap<OsString, bool>> {
        if !self.folders.contains_key(path) {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let here = self
                .folder(parent)
                .is_some_and(|names| names.get(OsString::from(name).as_os_str()) == Some(&true));
            let names = here
                .then(|| list(&self.top_level.join(path)))
                .filter(|names| !names.contains_key(OsString::from(".git").as_os_str()));
            self.folders.insert(path.to_owned(), names);
        }
        self.folders.get(path)?.as_ref()
    }
}

fn list(folder: &Path) -> HashMap<OsString, bool> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| {
            let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            (entry.file_name(), folder)
        })
        .collect()
}

/// What decides the blob of a file that did not change, apart from the files a snapshot holds: the
/// conversion settings, and the attribute files above the folder or outside the work tree.
fn fingerprint(workspace: &Path, info: &RepoInfo) -> Result<String, CheckpointError> {
    let top_level = &info.top_level;
    let config = conversion_config(workspace)?;
    // Only a set path needs Git to expand it.
    let is_named = config
        .split(|b| *b == 0)
        .any(|entry| entry.starts_with(b"core.attributesfile"));
    let named = if is_named {
        let query = os_args(&["config", "--type=path", "--get", "core.attributesFile"]);
        Some(git(workspace, &query, &[], None, true)?).filter(|out| out.code == 0)
    } else {
        None
    };
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let global = if let Some(named) = named {
        // Git reads a relative path from the top of the work tree.
        Some(top_level.join(named.text()))
    } else if let Some(config) = set("XDG_CONFIG_HOME") {
        Some(Path::new(&config).join("git/attributes"))
    } else {
        set("HOME")
            .or_else(|| set("USERPROFILE"))
            .map(|home| Path::new(&home).join(".config/git/attributes"))
    };
    let mut files = vec![info.common_dir.join("info/attributes")];
    files.extend(global);
    // Those inside the folder are in its tree, unless they are ignored; its own is looked at too.
    let mut folder = top_level.to_path_buf();
    files.push(folder.join(".gitattributes"));
    for part in info.prefix.split('/').filter(|part| !part.is_empty()) {
        folder.push(part);
        files.push(folder.join(".gitattributes"));
    }
    let mut print = String::from_utf8_lossy(&config).into_owned();
    for file in files {
        let signature = fs::metadata(&file)
            .ok()
            .map(|m| (m.modified().ok(), m.len()));
        print.push_str(&format!("\0{signature:?}"));
    }
    Ok(print)
}

fn set_modified(file: &Path, at: SystemTime) -> std::io::Result<()> {
    fs::File::options().write(true).open(file)?.set_modified(at)
}

/// Names a folder's index; the meta file holds the whole path.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests;
