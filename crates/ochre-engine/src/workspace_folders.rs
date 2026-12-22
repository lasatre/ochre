//! The repositories a project spans (T3's `workspace/WorkspaceFolders.ts`): the ones found inside
//! its folder, one level down and one more inside folders that are not repositories, less those
//! `t3.json` ignores, then the folders someone added on this machine.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ochre_core::{PROJECT_TRACKED_FOLDERS_MAX, TrackedFolder};
use serde::{Deserialize, Serialize};

pub use ochre_wire::workspace_folders::{FolderState, ProjectFolder};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScanSource {
    /// One level under the scanned folder, or two inside a folder that is not a repository.
    Child,
    /// Listed in the folder's `.code-workspace` file.
    CodeWorkspace,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannedFolder {
    pub path: String,
    pub name: String,
    pub is_git_repository: bool,
    pub source: ScanSource,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scan {
    pub workspace_root: String,
    pub is_git_repository: bool,
    /// The `.code-workspace` file the listed folders came from, when one was read.
    pub code_workspace_file: Option<String>,
    pub folders: Vec<ScannedFolder>,
}

/// What `TrackedFolder::name` allows (T3's `FOLDER_NAME_MAX`).
const FOLDER_NAME_MAX: usize = 128;
const CODE_WORKSPACE_EXTENSION: &str = ".code-workspace";

fn bounded_name(name: &str) -> String {
    name.trim()
        .chars()
        .take(FOLDER_NAME_MAX)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// A path as the app spells it: absolute, without Windows' verbatim prefix.
pub fn clean(path: &Path) -> String {
    let s = path.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}

/// What the file system resolves `path` to, or `path` itself when it cannot be resolved.
pub fn real_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .map(|p| PathBuf::from(clean(&p)))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn norm(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_owned();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// T3's `isWithinRoot`: `path` is `root` or lies below it.
pub fn is_within(path: &Path, root: &Path) -> bool {
    let (p, r) = (norm(path), norm(root));
    p == r || p.starts_with(&format!("{r}/"))
}

/// The folder `path` names, made absolute against `base`.
pub fn resolve(base: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    };
    lexical(&joined)
}

/// Resolves `.` and `..` without touching the file system.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn exists(p: &Path) -> bool {
    p.exists()
}

/// A repository is a folder with its own `.git`: a file that points at one, or a directory with a
/// `HEAD`. Tools can leave a directory with only `info/exclude` in it (T3 #54220).
pub fn is_repository(folder: &Path) -> bool {
    let entry = folder.join(".git");
    std::fs::metadata(&entry).is_ok_and(|m| !m.is_dir() || exists(&entry.join("HEAD")))
}

/// Whether the history of the repository in `folder` is its own. A linked worktree and a
/// submodule keep `.git` as a file and follow another repository; one made with
/// `git init --separate-git-dir` does too, and follows none (T3 #58808).
pub fn owns_history(folder: &Path) -> bool {
    let entry = folder.join(".git");
    let Ok(meta) = std::fs::metadata(&entry) else {
        return false;
    };
    if meta.is_dir() {
        return exists(&entry.join("HEAD"));
    }
    // Git itself reads such a file only up to 1 MiB.
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return false;
    }
    let text = std::fs::read_to_string(&entry).unwrap_or_default();
    let Some(target) = text.strip_prefix("gitdir:").map(str::trim) else {
        return false;
    };
    let checkout = real_path(folder);
    let git_dir = resolve(&checkout, target);
    !target.is_empty()
        && !exists(&git_dir.join("commondir"))
        && git_dir.join("HEAD").is_file()
        && git_dir.join("objects").is_dir()
        && git_dir.join("refs").is_dir()
        && !super::task_folders::is_submodule(&checkout)
}

pub fn classify(folder: &Path) -> FolderState {
    if is_repository(folder) {
        FolderState::Git
    } else if exists(folder) {
        FolderState::Plain
    } else {
        FolderState::Missing
    }
}

fn child_folders(folder: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.') && n != "node_modules")
        .collect();
    names.sort();
    names.into_iter().map(|n| folder.join(n)).collect()
}

/// Submodule paths a `.gitmodules` file declares, relative to its folder with `/` separators
/// (T3's `parseGitmodulesPaths`, Git's config syntax for sections and values).
pub fn parse_gitmodules_paths(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut paths: Vec<(String, String)> = Vec::new();
    let mut section: Option<String> = None;
    let mut index = 0;
    while index < lines.len() {
        let mut rest = lines[index].to_owned();
        // Git allows a key, or another section, on the same line after a section header.
        while let Some((name, len)) = section_header(&rest) {
            section = name;
            rest = rest[len..].to_owned();
        }
        index += 1;
        let trimmed = rest.trim_start();
        let Some(eq) = trimmed.find('=') else {
            continue;
        };
        let key = trimmed[..eq].trim();
        if key.is_empty()
            || !key.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            continue;
        }
        // Git's value syntax: unquoted whitespace at either end is dropped, `#` or `;` outside
        // quotes starts a comment, and a backslash escapes a character or continues the line.
        let mut raw: Vec<char> = trimmed[eq + 1..].chars().collect();
        let mut value = String::new();
        let mut blank = String::new();
        let mut quoted = false;
        let mut i = 0;
        while i < raw.len() {
            let c = raw[i];
            if !quoted && matches!(c, ' ' | '\t' | '\r') {
                if !value.is_empty() {
                    blank.push(c);
                }
                i += 1;
                continue;
            }
            if !quoted && (c == '#' || c == ';') {
                break;
            }
            value.push_str(&blank);
            blank.clear();
            if c == '"' {
                quoted = !quoted;
            } else if c != '\\' {
                value.push(c);
            } else if i == raw.len() - 1 {
                if let Some(next) = lines.get(index) {
                    raw.extend(next.chars());
                    index += 1;
                }
            } else {
                i += 1;
                value.push(match raw[i] {
                    'n' => '\n',
                    't' => '\t',
                    'b' => '\u{8}',
                    other => other,
                });
            }
            i += 1;
        }
        if let Some(name) = &section
            && key.eq_ignore_ascii_case("path")
        {
            let value = value.trim_end_matches('/').to_owned();
            match paths.iter_mut().find(|(n, _)| n == name) {
                Some(entry) => entry.1 = value,
                None => paths.push((name.clone(), value)),
            }
        }
    }
    paths
        .into_iter()
        .map(|(_, p)| p)
        .filter(|p| !p.is_empty())
        .collect()
}

/// `[submodule "name"]` at the start of `line`: the submodule's name (`None` for another
/// section) and how much of the line the header takes.
fn section_header(line: &str) -> Option<(Option<String>, usize)> {
    let trimmed = line.trim_start();
    let lead = line.len() - trimmed.len();
    let inner = trimmed.strip_prefix('[')?;
    let mut in_quote = false;
    let mut end = None;
    let mut chars = inner.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' if in_quote => {
                chars.next();
            }
            '"' => in_quote = !in_quote,
            ']' if !in_quote => {
                end = Some(i);
                break;
            }
            _ => {}
        }
    }
    let end = end?;
    let header = &inner[..end];
    let used = lead + 1 + end + 1;
    let lower = header.to_lowercase();
    let name = if lower == "submodule"
        || lower.starts_with("submodule ")
        || lower.starts_with("submodule.")
    {
        let quoted = header.find('"').and_then(|a| {
            let b = header.rfind('"')?;
            (b > a).then(|| header[a + 1..b].replace("\\\"", "\""))
        });
        Some(quoted.unwrap_or_else(|| {
            header["submodule".len()..]
                .trim_start_matches('.')
                .to_lowercase()
        }))
    } else {
        None
    };
    Some((name, used))
}

fn read_code_workspace_folders(root: &Path, file_name: &str) -> Option<Vec<(PathBuf, String)>> {
    #[derive(Deserialize)]
    struct Entry {
        path: Option<String>,
        name: Option<String>,
    }
    #[derive(Deserialize)]
    struct Doc {
        #[serde(default)]
        folders: Vec<Entry>,
    }
    let text = std::fs::read_to_string(root.join(file_name)).ok()?;
    let doc: Doc = serde_json::from_str(&crate::project_file::strip_lenient(&text)).ok()?;
    Some(
        doc.folders
            .into_iter()
            .filter_map(|f| {
                let path = f.path.filter(|p| !p.is_empty())?;
                let resolved = resolve(root, &path);
                if resolved.to_string_lossy() != resolved.to_string_lossy().trim() {
                    return None;
                }
                let name = f
                    .name
                    .map(|n| bounded_name(&n))
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| {
                        bounded_name(
                            &resolved
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        )
                    });
                Some((resolved, name))
            })
            .collect(),
    )
}

/// Finds the repositories under `root` and the folders its `.code-workspace` file lists
/// (T3's `WorkspaceFolders.scan`), at most `limit` of them.
pub fn scan(root: &str, limit: usize) -> Result<Scan, String> {
    let root = lexical(Path::new(root.trim()));
    let mut names: Vec<String> = std::fs::read_dir(&root)
        .map_err(|_| format!("Could not read {}.", root.display()))?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let code_workspace_file = names
        .iter()
        .find(|n| n.ends_with(CODE_WORKSPACE_EXTENSION))
        .cloned();
    let listed = code_workspace_file
        .as_deref()
        .and_then(|f| read_code_workspace_folders(&root, f));
    // A worktree of another repository is that repository's, so only folders with their own
    // history are offered. A plain child is looked into once: wrappers keep repositories under
    // folders such as `src` or `packages`.
    let mut children: Vec<(PathBuf, String)> = Vec::new();
    for name in names
        .iter()
        .filter(|n| !n.starts_with('.') && *n != "node_modules")
    {
        let folder = root.join(name);
        if owns_history(&folder) {
            children.push((folder, bounded_name(name)));
        } else if is_repository(&folder) {
            continue;
        } else {
            for nested in child_folders(&folder) {
                if owns_history(&nested) {
                    let name = nested
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    children.push((nested, bounded_name(&name)));
                }
            }
        }
    }
    let submodules: HashSet<String> = parse_gitmodules_paths(
        &std::fs::read_to_string(root.join(".gitmodules")).unwrap_or_default(),
    )
    .into_iter()
    .collect();
    let real_root = real_path(&root);
    let mut seen = HashSet::new();
    let mut folders = Vec::new();
    let candidates = listed
        .unwrap_or_default()
        .into_iter()
        .map(|(p, n)| (p, n, ScanSource::CodeWorkspace))
        .chain(children.into_iter().map(|(p, n)| (p, n, ScanSource::Child)));
    for (path, name, source) in candidates {
        let real = real_path(&path);
        // The scanned folder and its parents are never tracked, however a symlink names them.
        if is_within(&real_root, &real) || !seen.insert(norm(&real)) {
            continue;
        }
        let relative = path
            .strip_prefix(&root)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if submodules.contains(&relative) {
            continue;
        }
        let state = classify(&path);
        if state == FolderState::Missing {
            continue;
        }
        folders.push(ScannedFolder {
            path: clean(&path),
            name,
            is_git_repository: state == FolderState::Git,
            source,
        });
    }
    folders.truncate(limit);
    Ok(Scan {
        workspace_root: clean(&root),
        is_git_repository: is_repository(&root),
        code_workspace_file: code_workspace_file
            .filter(|_| code_workspace_listed(&root, &names))
            .map(|f| clean(&root.join(f))),
        folders,
    })
}

fn code_workspace_listed(root: &Path, names: &[String]) -> bool {
    names
        .iter()
        .find(|n| n.ends_with(CODE_WORKSPACE_EXTENSION))
        .is_some_and(|f| read_code_workspace_folders(root, f).is_some())
}

/// The repositories inside a project folder, read from disk: the ones a scan finds there, less
/// those the project's `t3.json` leaves out. A folder outside it is never found this way, since
/// tracking one grants agents a place they could not reach before.
pub fn discover(workspace_root: &str) -> Vec<TrackedFolder> {
    let root = lexical(Path::new(workspace_root.trim()));
    let ignored: Vec<PathBuf> = crate::project_file::read(&root)
        .ignored_repositories()
        .iter()
        .map(|entry| resolve(&root, entry))
        .collect();
    // Everything the scan could find would be dropped, so skip the walk.
    if ignored.iter().any(|entry| is_within(&root, entry)) {
        return Vec::new();
    }
    let Ok(scan) = scan(workspace_root, usize::MAX) else {
        return Vec::new();
    };
    let real_root = real_path(&root);
    scan.folders
        .into_iter()
        .filter(|f| {
            let path = Path::new(&f.path);
            f.is_git_repository
                && !ignored
                    .iter()
                    .any(|entry| norm(path) == norm(entry) || is_within(path, entry))
        })
        .filter(|f| {
            // A link to a repository elsewhere is not inside the project, whatever its name says,
            // and a worktree a workspace file lists follows another repository.
            let path = Path::new(&f.path);
            let real = real_path(path);
            owns_history(path) && norm(&real) != norm(&real_root) && is_within(&real, &real_root)
        })
        .map(|f| TrackedFolder {
            path: f.path,
            name: f.name,
        })
        .collect()
}

/// The found repositories, then the folders someone added. Someone chose the added ones, so the
/// found ones give way when both do not fit. The flag says which were found.
pub fn merge(
    discovered: Vec<TrackedFolder>,
    added: &[TrackedFolder],
) -> Vec<(TrackedFolder, bool)> {
    let found: HashSet<String> = discovered
        .iter()
        .map(|f| norm(Path::new(&f.path)))
        .collect();
    let added: Vec<&TrackedFolder> = added
        .iter()
        .filter(|f| !found.contains(&norm(Path::new(&f.path))))
        .take(PROJECT_TRACKED_FOLDERS_MAX)
        .collect();
    let room = PROJECT_TRACKED_FOLDERS_MAX - added.len();
    discovered
        .into_iter()
        .take(room)
        .map(|f| (f, true))
        .chain(added.into_iter().map(|f| (f.clone(), false)))
        .collect()
}

/// Every folder a project works in besides its own: the repositories found inside it now, then
/// the folders someone added. Read from disk each time, so a clone or a removal shows at once.
pub fn project_folders(root: &str, added: &[TrackedFolder]) -> Vec<(TrackedFolder, bool)> {
    merge(discover(root), added)
}

/// [`project_folders`], with each folder's state on disk (T3's `workspace.listFolders`).
pub fn list(root: &str, added: &[TrackedFolder]) -> Vec<ProjectFolder> {
    project_folders(root, added)
        .into_iter()
        .map(|(f, discovered)| ProjectFolder {
            state: classify(Path::new(&f.path)),
            name: f.name,
            path: f.path,
            discovered,
        })
        .collect()
}

/// The folders a `.code-workspace` file or a scan offers that the project does not hold yet
/// (T3's `suggestedTrackedFolders`): only the workspace file's, since the rest is found
/// without asking.
pub fn suggested(folders: &[ProjectFolder], scan: &Scan) -> Vec<ScannedFolder> {
    let held: HashSet<String> = folders.iter().map(|f| norm(Path::new(&f.path))).collect();
    scan.folders
        .iter()
        .filter(|f| {
            f.source == ScanSource::CodeWorkspace && !held.contains(&norm(Path::new(&f.path)))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use std::fs;
    use std::process::Command;

    pub(crate) fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    pub(crate) fn repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", "init"]);
    }

    fn names(folders: &[TrackedFolder]) -> Vec<String> {
        folders.iter().map(|f| f.name.clone()).collect()
    }

    #[test]
    fn repositories_are_found_one_level_down_and_one_more_inside_plain_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        repo(&root.join("api"));
        repo(&root.join("web"));
        repo(&root.join("packages").join("ui"));
        // Two levels inside a plain folder is too deep; node_modules and dot folders are skipped.
        repo(&root.join("packages").join("deep").join("x"));
        repo(&root.join("node_modules").join("dep"));
        repo(&root.join(".hidden").join("r"));
        let found = discover(&clean(&root));
        assert_eq!(names(&found), ["api", "ui", "web"]);
    }

    #[test]
    fn a_repository_inside_a_repository_project_is_found_and_the_project_itself_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("mono");
        repo(&root);
        repo(&root.join("vendor").join("lib"));
        assert_eq!(names(&discover(&clean(&root))), ["lib"]);
    }

    #[test]
    fn t3_json_ignores_repositories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        repo(&root.join("api"));
        repo(&root.join("vendor").join("big"));
        repo(&root.join("vendor").join("small"));
        fs::write(
            root.join("t3.json"),
            r#"{"ignoreRepositories":["vendor/big"]}"#,
        )
        .unwrap();
        assert_eq!(names(&discover(&clean(&root))), ["api", "small"]);
        fs::write(root.join("t3.json"), r#"{"ignoreRepositories":["vendor"]}"#).unwrap();
        assert_eq!(names(&discover(&clean(&root))), ["api"]);
        fs::write(root.join("t3.json"), r#"{"ignoreRepositories":["."]}"#).unwrap();
        assert!(discover(&clean(&root)).is_empty());
    }

    #[test]
    fn worktrees_and_submodules_of_other_repositories_are_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        repo(&root.join("api"));
        git(
            &root.join("api"),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "other",
                &clean(&root.join("api-wt")),
            ],
        );
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"s\"]\n\tpath = sub/mod\n",
        )
        .unwrap();
        repo(&root.join("sub").join("mod"));
        let found = discover(&clean(&root));
        assert_eq!(names(&found), ["api"]);
    }

    /// T3 #58808 and #54220.
    #[test]
    fn a_separate_git_directory_is_a_repository_and_a_leftover_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        let checkout = root.join("apart");
        fs::create_dir_all(&checkout).unwrap();
        let git_dir = dir.path().join("store.git");
        git(
            &checkout,
            &["init", "-q", "--separate-git-dir", &clean(&git_dir)],
        );
        assert!(checkout.join(".git").is_file());
        fs::create_dir_all(root.join("partial/.git/info")).unwrap();
        fs::write(root.join("partial/.git/info/exclude"), "x\n").unwrap();
        fs::create_dir_all(root.join(".git/info")).unwrap();
        assert_eq!(names(&discover(&clean(&root))), ["apart"]);
        assert_eq!(classify(&root), FolderState::Plain);
        assert_eq!(classify(&root.join("partial")), FolderState::Plain);
    }

    #[test]
    fn a_code_workspace_file_lists_folders_to_import() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        repo(&root.join("api"));
        let outside = dir.path().join("elsewhere");
        repo(&outside);
        fs::write(
            root.join("shop.code-workspace"),
            r#"{ // comments are fine
                "folders": [ {"path": "api"}, {"path": "../elsewhere", "name": "Other"}, {"path": "gone"} ], }"#,
        )
        .unwrap();
        let scan = scan(&clean(&root), PROJECT_TRACKED_FOLDERS_MAX).unwrap();
        assert!(
            scan.code_workspace_file
                .as_deref()
                .unwrap()
                .ends_with("shop.code-workspace")
        );
        let listed: Vec<_> = scan
            .folders
            .iter()
            .filter(|f| f.source == ScanSource::CodeWorkspace)
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(listed, ["api", "Other"]);
        // The folder outside the project is only offered, never found by discovery.
        let held = list(&clean(&root), &[]);
        let offered = suggested(&held, &scan);
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].name, "Other");
    }

    #[test]
    fn added_folders_come_after_the_found_ones_and_win_when_they_do_not_fit() {
        let found: Vec<TrackedFolder> = (0..PROJECT_TRACKED_FOLDERS_MAX)
            .map(|i| TrackedFolder {
                path: format!("/p/f{i}"),
                name: format!("f{i}"),
            })
            .collect();
        let added = vec![
            TrackedFolder {
                path: "/x/one".into(),
                name: "one".into(),
            },
            TrackedFolder {
                path: "/p/f0".into(),
                name: "dup".into(),
            },
        ];
        let merged = merge(found, &added);
        assert_eq!(merged.len(), PROJECT_TRACKED_FOLDERS_MAX);
        let last = merged.last().unwrap();
        assert_eq!(last.0.name, "one");
        assert!(!last.1);
        assert!(merged[0].1);
        // The duplicate of a found folder is dropped, so exactly one found folder gave way.
        assert!(merged.iter().all(|(f, _)| f.name != "dup"));
        assert!(merged.iter().all(|(f, _)| f.name != "f127"));
    }

    #[test]
    fn gitmodules_paths_follow_gits_config_syntax() {
        let text = "[submodule \"a\"]\n\tpath = libs/a\n\turl = x\n[submodule \"b\"] path = \"libs/b/\" ; comment\n[other]\n\tpath = nope\n";
        assert_eq!(parse_gitmodules_paths(text), ["libs/a", "libs/b"]);
    }

    #[test]
    fn a_folders_state_is_git_plain_or_missing() {
        let dir = tempfile::tempdir().unwrap();
        repo(&dir.path().join("r"));
        fs::create_dir_all(dir.path().join("p")).unwrap();
        assert_eq!(classify(&dir.path().join("r")), FolderState::Git);
        assert_eq!(classify(&dir.path().join("p")), FolderState::Plain);
        assert_eq!(classify(&dir.path().join("zz")), FolderState::Missing);
    }
}
