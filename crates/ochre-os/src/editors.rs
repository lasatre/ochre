//! "Open in" editors (T3's `packages/contracts/src/editor.ts`, `packages/shared/src/editor.ts`
//! and `apps/server/src/process/externalLauncher.ts`): which editors are installed, the command
//! line that opens a path in one, and spawning it detached.
//!
//! Detection and launching take an [`Env`] so tests can point them at a temp directory with fake
//! `.cmd` shims; nothing here reads the process environment except [`Env::from_process`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::file_manager::{self, Handlers, Step};

/// How an editor is told which file (and where in it) to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchStyle {
    /// `editor path[:line[:col]]`.
    DirectPath,
    /// VS Code's `--goto path:line:col`, `--new-window folder`.
    Goto,
    /// JetBrains' `[project] --line n [--column n] path`.
    LineColumn,
}

#[derive(Debug)]
pub struct Editor {
    pub id: &'static str,
    pub label: &'static str,
    /// The command names tried in order; none for the file manager.
    pub commands: &'static [&'static str],
    pub base_args: &'static [&'static str],
    pub style: LaunchStyle,
}

const fn editor(
    id: &'static str,
    label: &'static str,
    commands: &'static [&'static str],
    base_args: &'static [&'static str],
    style: LaunchStyle,
) -> Editor {
    Editor {
        id,
        label,
        commands,
        base_args,
        style,
    }
}

use LaunchStyle::{DirectPath, Goto, LineColumn};

/// T3's catalog, in its order (the first installed editor is the default favorite).
pub const EDITORS: [Editor; 21] = [
    // File and workspace opens must target the IDE even when the Agents Window is active.
    editor("cursor", "Cursor", &["cursor"], &["--classic"], Goto),
    editor("trae", "Trae", &["trae"], &[], Goto),
    editor("kiro", "Kiro", &["kiro"], &["ide"], Goto),
    editor("vscode", "VS Code", &["code"], &[], Goto),
    editor(
        "vscode-insiders",
        "VS Code Insiders",
        &["code-insiders"],
        &[],
        Goto,
    ),
    editor("vscodium", "VSCodium", &["codium"], &[], Goto),
    editor("zed", "Zed", &["zed", "zeditor"], &[], DirectPath),
    // The IDE ships antigravity-ide; agy is the standalone CLI.
    editor(
        "antigravity",
        "Antigravity",
        &["antigravity-ide", "agy-ide"],
        &[],
        Goto,
    ),
    editor("idea", "IntelliJ IDEA", &["idea"], &[], LineColumn),
    editor("aqua", "Aqua", &["aqua"], &[], LineColumn),
    editor("clion", "CLion", &["clion"], &[], LineColumn),
    editor("datagrip", "DataGrip", &["datagrip"], &[], LineColumn),
    editor("dataspell", "DataSpell", &["dataspell"], &[], LineColumn),
    editor("goland", "GoLand", &["goland"], &[], LineColumn),
    editor("phpstorm", "PhpStorm", &["phpstorm"], &[], LineColumn),
    editor("pycharm", "PyCharm", &["pycharm"], &[], LineColumn),
    editor("rider", "Rider", &["rider"], &[], LineColumn),
    editor("rubymine", "RubyMine", &["rubymine"], &[], LineColumn),
    editor("rustrover", "RustRover", &["rustrover"], &[], LineColumn),
    editor("webstorm", "WebStorm", &["webstorm"], &[], LineColumn),
    editor("file-manager", "File Manager", &[], &[], DirectPath),
];

pub use ochre_wire::editors::FILE_MANAGER;

pub fn find(id: &str) -> Option<&'static Editor> {
    EDITORS.iter().find(|e| e.id == id)
}

/// T3's `getLocalFileManagerName`: what the host calls its file manager.
pub fn file_manager_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Finder"
    } else if cfg!(windows) {
        "Explorer"
    } else {
        "Files"
    }
}

/// The install folder names JetBrains and VS Code use when they differ from the label.
fn install_names(id: &str, label: &'static str) -> Vec<&'static str> {
    match id {
        "vscode" => vec!["Visual Studio Code"],
        "vscode-insiders" => vec!["Visual Studio Code - Insiders"],
        // `Antigravity.app` is the separate Hub, not the IDE.
        "antigravity" => vec!["Antigravity IDE"],
        "idea" => vec![
            "IntelliJ IDEA",
            "IntelliJ IDEA CE",
            "IntelliJ IDEA Ultimate",
        ],
        "pycharm" => vec!["PyCharm", "PyCharm CE"],
        "rider" => vec!["Rider", "JetBrains Rider"],
        _ => vec![label],
    }
}

/// What detection and launching read from the machine.
#[derive(Clone, Debug, Default)]
pub struct Env {
    pub windows: bool,
    pub path: Vec<PathBuf>,
    /// Upper-case with the dot: `.EXE`.
    pub pathext: Vec<String>,
    pub local_app_data: Option<PathBuf>,
    /// `ProgramFiles`, `ProgramFiles(x86)` and `ProgramW6432`.
    pub program_files: Vec<PathBuf>,
    /// Who opens a folder.
    pub folders: Handlers,
    /// The user's home folder; off Windows only.
    pub home: Option<PathBuf>,
    /// A screen to open something on. Windows always has one.
    pub screen: bool,
}

impl Env {
    pub fn from_process() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let windows = cfg!(windows);
        let home = var("HOME").map(PathBuf::from).filter(|_| !windows);
        #[cfg(target_os = "linux")]
        let path = crate::linux::editors::folders(home.as_deref().unwrap_or(Path::new("/")));
        #[cfg(not(target_os = "linux"))]
        let path = var("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        let pathext = if windows {
            parse_pathext(var("PATHEXT").and_then(|v| v.into_string().ok()).as_deref())
        } else {
            Vec::new()
        };
        Self {
            windows,
            path,
            pathext,
            local_app_data: var("LOCALAPPDATA").map(PathBuf::from),
            program_files: ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
                .iter()
                .filter_map(|n| var(n).map(PathBuf::from))
                .collect(),
            folders: crate::file_manager::registered(),
            home,
            #[cfg(target_os = "linux")]
            screen: crate::linux::session::here() || !crate::linux::session::vars().is_empty(),
            #[cfg(not(target_os = "linux"))]
            screen: true,
        }
    }
}

/// T3's `resolveWindowsPathExtensions`.
pub fn parse_pathext(raw: Option<&str>) -> Vec<String> {
    let fallback = || [".COM", ".EXE", ".BAT", ".CMD"].map(str::to_owned).to_vec();
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return fallback();
    };
    let mut out: Vec<String> = Vec::new();
    for entry in raw.split(';') {
        let e = entry.trim();
        if e.is_empty() {
            continue;
        }
        let e = if e.starts_with('.') {
            e.to_uppercase()
        } else {
            format!(".{}", e.to_uppercase())
        };
        if !out.contains(&e) {
            out.push(e);
        }
    }
    if out.is_empty() { fallback() } else { out }
}

/// A file the OS would run: on Windows one whose extension is in `PATHEXT`.
fn is_executable(path: &Path, env: &Env) -> bool {
    if !path.is_file() {
        return false;
    }
    if env.windows {
        return path.extension().is_some_and(|e| {
            let ext = format!(".{}", e.to_string_lossy().to_uppercase());
            env.pathext.contains(&ext)
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// T3's `resolveCommandCandidates`: the file names one command may be stored under.
fn candidates(command: &str, env: &Env) -> Vec<String> {
    if !env.windows {
        return vec![command.to_owned()];
    }
    let ext = Path::new(command)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()));
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    if let Some(ext) = ext.filter(|e| env.pathext.contains(&e.to_uppercase())) {
        let stem = &command[..command.len() - ext.len()];
        push(command.to_owned());
        push(format!("{stem}{}", ext.to_uppercase()));
        push(format!("{stem}{}", ext.to_lowercase()));
        return out;
    }
    for ext in &env.pathext {
        push(format!("{command}{ext}"));
        push(format!("{command}{}", ext.to_lowercase()));
    }
    out
}

fn is_explicit_path(command: &str, env: &Env) -> bool {
    command.contains('/') || (env.windows && command.contains('\\'))
}

/// Every executable `command` resolves to on `PATH`, in order, stopping after the first match
/// `stop` accepts. A command with a folder is checked where it says.
pub fn resolve_command_paths(
    command: &str,
    env: &Env,
    stop: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let names = candidates(command, env);
    if is_explicit_path(command, env) {
        return names
            .into_iter()
            .map(PathBuf::from)
            .find(|p| is_executable(p, env))
            .into_iter()
            .collect();
    }
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for dir in &env.path {
        if dir.as_os_str().is_empty() || !seen.insert(dir.clone()) {
            continue;
        }
        for name in &names {
            let candidate = dir.join(name);
            if is_executable(&candidate, env) {
                let done = stop(&candidate);
                found.push(candidate);
                if done {
                    return found;
                }
                break;
            }
        }
    }
    found
}

pub fn resolve_command_path(command: &str, env: &Env) -> Option<PathBuf> {
    resolve_command_paths(command, env, |_| true)
        .into_iter()
        .next()
}

/// The nearest Zed folder identifies the channel, even below a user named zedpreview.
fn is_prerelease_zed_path(path: &Path) -> bool {
    let install = path
        .parent()
        .into_iter()
        .flat_map(|p| p.components().rev())
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .find(|c| c.contains("zed"));
    install.is_some_and(|i| i.contains("nightly") || i.contains("preview"))
}

/// The IDE launcher's `bin` sits beside or in `resources/app`; only Kiro's router needs `ide`.
fn is_kiro_ide_launcher(command: &Path) -> bool {
    let real = std::fs::canonicalize(command).unwrap_or_else(|_| command.to_path_buf());
    let Some(install) = real.parent().and_then(Path::parent) else {
        return false;
    };
    let text = install.to_string_lossy().replace('\\', "/").to_lowercase();
    text.ends_with("/resources/app") || install.join("resources").join("app").exists()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub command: PathBuf,
    pub base_args: Vec<String>,
}

fn base_args(editor: &Editor) -> Vec<String> {
    editor.base_args.iter().map(|s| (*s).to_owned()).collect()
}

/// T3's `resolveEditorCommand`, for the platforms Ochre runs on: PATH first, then the places
/// installers put editors that do not add themselves to PATH.
pub fn resolve_editor(editor: &Editor, env: &Env) -> Option<Resolved> {
    if editor.commands.is_empty() {
        return None;
    }
    let base = base_args(editor);
    if env.windows && editor.id == "zed" {
        let stable = |p: &Path| !is_prerelease_zed_path(p);
        let mut first: Option<PathBuf> = None;
        for command in editor.commands {
            let matches = resolve_command_paths(command, env, stable);
            // Bypass PATH only when stable is behind a prerelease install.
            if let Some(found) = matches.iter().find(|p| stable(p)) {
                return Some(Resolved {
                    command: found.clone(),
                    base_args: base,
                });
            }
            if first.is_none() && !matches.is_empty() {
                first = Some(matches[0].clone());
            }
        }
        if let Some(command) = first {
            return Some(Resolved {
                command,
                base_args: base,
            });
        }
    } else {
        for command in editor.commands {
            if editor.id == "kiro" {
                let Some(found) = resolve_command_paths(command, env, |_| true)
                    .into_iter()
                    .next()
                else {
                    continue;
                };
                let ide = is_kiro_ide_launcher(&found);
                return Some(Resolved {
                    command: found,
                    base_args: if ide { Vec::new() } else { base },
                });
            }
            #[cfg(target_os = "linux")]
            let found =
                resolve_command_paths(command, env, |p| !crate::linux::editors::is_zfs_daemon(p))
                    .into_iter()
                    .find(|p| !crate::linux::editors::is_zfs_daemon(p));
            #[cfg(not(target_os = "linux"))]
            let found = resolve_command_path(command, env);
            if let Some(found) = found {
                return Some(Resolved {
                    command: found,
                    base_args: base,
                });
            }
        }
    }
    for candidate in fallback_candidates(editor, env) {
        if let Some(found) = resolve_command_path(&candidate.to_string_lossy(), env) {
            #[cfg(target_os = "linux")]
            if crate::linux::editors::is_zfs_daemon(&found) {
                continue;
            }
            let ide = editor.id == "kiro" && (env.windows || is_kiro_ide_launcher(&found));
            return Some(Resolved {
                command: found,
                base_args: if ide { Vec::new() } else { base },
            });
        }
    }
    None
}

/// Where an installer leaves an editor that is not on PATH.
fn fallback_candidates(editor: &Editor, env: &Env) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(home) = &env.home {
        return crate::linux::editors::candidates(editor, home, &env.path, Path::new("/"));
    }
    if !env.windows {
        return Vec::new();
    }
    let command = editor.commands[0];
    let jetbrains = editor.style == LineColumn;
    let names = install_names(editor.id, editor.label);
    let mut roots: Vec<PathBuf> = env
        .local_app_data
        .iter()
        .map(|d| d.join("Programs"))
        .collect();
    roots.extend(env.program_files.iter().cloned());
    let mut out: Vec<PathBuf> = Vec::new();
    let mut toolbox: Option<PathBuf> = None;
    if jetbrains {
        if let Some(local) = &env.local_app_data {
            let dir = local.join("JetBrains").join("Toolbox").join("scripts");
            out.push(dir.join(format!("{command}.cmd")));
            toolbox = Some(dir);
        }
        for dir in roots.iter().flat_map(|r| [r.clone(), r.join("JetBrains")]) {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<String> = entries
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect();
            entries.sort();
            for entry in entries {
                if names
                    .iter()
                    .any(|n| entry == *n || entry.starts_with(&format!("{n} ")))
                {
                    out.push(
                        dir.join(&entry)
                            .join("bin")
                            .join(format!("{command}64.exe")),
                    );
                    out.push(dir.join(&entry).join("bin").join(format!("{command}.exe")));
                }
            }
        }
    } else {
        let name = match editor.id {
            "vscode" => "Microsoft VS Code",
            "vscode-insiders" => "Microsoft VS Code Insiders",
            _ => editor.label,
        };
        for root in &roots {
            let base = root.join(name);
            out.push(
                base.join("resources/app/bin")
                    .join(format!("{command}.cmd")),
            );
            out.push(base.join("resources/app/bin/code.cmd"));
            out.push(base.join("bin").join(format!("{command}.cmd")));
            out.push(base.join("bin/code.cmd"));
            if editor.id == "zed" {
                out.push(base.join("bin/zed.exe"));
                out.push(base.join("zed.exe"));
            }
        }
    }
    if let Some(dir) = toolbox {
        // Toolbox names a launch script `idea1`, `idea2`, ... while `idea` is taken, and keeps
        // that name after the other install is removed: tried after every canonical candidate.
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut numbered: Vec<String> = entries
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|entry| {
                    entry.strip_prefix(command).is_some_and(|rest| {
                        rest.strip_suffix(".cmd").is_some_and(|digits| {
                            !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
                        })
                    })
                })
                .collect();
            numbered.sort_by(|a, b| a.len().cmp(&b.len()).then(a.cmp(b)));
            out.extend(numbered.into_iter().map(|n| dir.join(n)));
        }
    }
    out
}

/// The editors this machine has, as ids in catalog order. The file manager is always offered
/// where there is one (Windows and macOS have one built in), and on Linux the terminal.
pub fn available(env: &Env) -> Vec<&'static str> {
    let found = EDITORS
        .iter()
        .filter(|e| {
            if e.commands.is_empty() {
                // A server without a desktop has none, and one without a handler would do nothing.
                cfg!(any(windows, target_os = "macos"))
                    || crate::file_manager::is_pinned()
                    || (env.screen && env.folders != Handlers::default())
            } else {
                resolve_editor(e, env).is_some()
            }
        })
        .map(|e| e.id);
    #[cfg(target_os = "linux")]
    let found = found.chain(
        (env.screen && !crate::file_manager::is_pinned() && crate::programs::terminal().is_some())
            .then_some(TERMINAL),
    );
    found.collect()
}

/// The id of the entry that opens a folder in the user's terminal. Linux only: there a desktop
/// has one that a program can find.
pub const TERMINAL: &str = "terminal";

const CACHE_TTL: Duration = Duration::from_secs(60);

/// Installed editors, found at most once a minute and always off the caller's thread: a stale
/// answer is returned at once while a refresh runs (T3's stale-while-revalidate cache).
pub fn available_cached() -> Vec<&'static str> {
    refresh_cache(false)
}

/// [available_cached], but the very first call looks for itself instead of answering empty:
/// for callers (the CLI, MCP) that would otherwise be told there are no editors.
pub fn available_blocking() -> Vec<&'static str> {
    refresh_cache(true)
}

type Cache = (Option<Instant>, Vec<&'static str>, bool);
static CACHE: Mutex<Cache> = Mutex::new((None, Vec::new(), false));

fn refresh_cache(wait_when_empty: bool) -> Vec<&'static str> {
    if wait_when_empty && CACHE.lock().unwrap_or_else(|e| e.into_inner()).0.is_none() {
        let found = available(&Env::from_process());
        *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = (Some(Instant::now()), found, false);
    }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let stale = cache.0.is_none_or(|at| at.elapsed() >= CACHE_TTL);
    if stale && !cache.2 {
        cache.2 = true;
        std::thread::spawn(|| {
            let found = available(&Env::from_process());
            let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            *cache = (Some(Instant::now()), found, false);
        });
    }
    cache.1.clone()
}

pub use ochre_wire::editors::Position;

/// `path:line[:col]` split into its parts: the shortest path that leaves a numeric suffix.
fn parse_suffix(target: &str) -> Option<(String, u32, Option<u32>)> {
    for (i, _) in target.match_indices(':') {
        if i == 0 {
            continue;
        }
        let mut rest = target[i + 1..].split(':');
        let (Some(line), column, None) = (rest.next(), rest.next(), rest.next()) else {
            continue;
        };
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if digits(line) && column.is_none_or(digits) {
            return Some((
                target[..i].to_owned(),
                line.parse().ok()?,
                column.and_then(|c| c.parse().ok()),
            ));
        }
    }
    None
}

/// JavaScript's `!Number.isNaN(Number(segment))`.
fn is_js_number(segment: &str) -> bool {
    let s = segment.trim();
    if s.is_empty() {
        return true;
    }
    let lower = s.to_lowercase();
    if ["0x", "0o", "0b"].iter().any(|p| lower.starts_with(p)) {
        let radix = match &lower[..2] {
            "0x" => 16,
            "0o" => 8,
            _ => 2,
        };
        return u128::from_str_radix(&lower[2..], radix).is_ok();
    }
    s.chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
        && s.parse::<f64>().is_ok()
}

/// T3's `resolveCommandEditorArgs`.
pub fn editor_args(
    editor: &Editor,
    target: &str,
    is_directory: bool,
    project_root: Option<&str>,
    position: Option<Position>,
) -> Vec<String> {
    let parsed = match position {
        None => parse_suffix(target),
        Some(p) => p.line.map(|line| (target.to_owned(), line, p.column)),
    };
    let positioned = match &parsed {
        None => target.to_owned(),
        Some((path, line, column)) => {
            let mut s = format!("{path}:{line}");
            if let Some(c) = column {
                s.push_str(&format!(":{c}"));
            }
            s
        }
    };
    match editor.style {
        DirectPath => vec![positioned],
        Goto => {
            // An existing folder wins over a position: `build:2026` is a legal folder name.
            // Without a window flag, VS Code's window settings may replace the last active window.
            if is_directory {
                return vec!["--new-window".into(), target.to_owned()];
            }
            // VS Code splits every numeric colon segment, including ones inside the filename.
            if position.is_some() && target.split(':').any(is_js_number) {
                return vec![target.to_owned()];
            }
            if parsed.is_some() {
                vec!["--goto".into(), positioned]
            } else {
                vec![target.to_owned()]
            }
        }
        LineColumn => match parsed {
            None => vec![target.to_owned()],
            Some((path, line, column)) => {
                let mut out = Vec::new();
                // Only positioned targets get the root: a folder would open as a second project.
                out.extend(project_root.map(str::to_owned));
                out.push("--line".into());
                out.push(line.to_string());
                if let Some(c) = column {
                    // JetBrains IDEs count `--column` from 0; targets count columns from 1.
                    out.push("--column".into());
                    out.push(c.saturating_sub(1).to_string());
                }
                out.push(path);
                out
            }
        },
    }
}

pub use ochre_wire::editors::OpenRequest;

#[derive(Debug, thiserror::Error)]
pub enum EditorError {
    #[error("unknown editor `{0}`")]
    Unknown(String),
    #[error("{label} is not installed (no `{command}` command was found)")]
    NotInstalled {
        label: &'static str,
        command: &'static str,
    },
    #[error("{name} was not found at {path}")]
    ProgramMissing { name: String, path: String },
    #[error("the file manager is not available here")]
    NoFileManager,
    #[error("{0} does not exist, so it cannot be shown in the file manager")]
    TargetMissing(String),
    #[error("the file manager did not open: {0}")]
    FileManager(String),
    #[error("that path has characters a Windows command shim cannot take safely")]
    UnsafeArgument,
    #[error("could not start {command}: {source}")]
    Spawn {
        command: String,
        source: std::io::Error,
    },
    #[error("a test opens nothing on the computer it runs on: {0}")]
    InTest(String),
}

static BARRED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From here on this process opens and starts nothing: [`open`] fails instead. `ochre_testdir`
/// calls it, so every test with a folder or an engine of its own is held to it.
pub fn bar() {
    BARRED.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn barred() -> bool {
    cfg!(test) || BARRED.load(std::sync::atomic::Ordering::Relaxed)
}

/// What [`plan`] decided, carried out by [`open`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    Run(Launch),
    Files(Step),
}

/// A program to start with [`spawn`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// An argument Explorer parses itself, passed without Rust's quoting.
    pub raw_arg: Option<String>,
    /// Gets a console window of its own if it is a console program (one the user added).
    pub console: bool,
    /// The folder it starts in, when that matters.
    pub cwd: Option<PathBuf>,
}

/// T3's `resolveEditorLaunch`: the command that opens `request` in editor `id`.
pub fn plan(id: &str, request: &OpenRequest, env: &Env) -> Result<Plan, EditorError> {
    #[cfg(target_os = "linux")]
    if id == TERMINAL {
        let (label, command) = ("The terminal", "x-terminal-emulator");
        return crate::programs::in_terminal(&request.target)
            .map(Plan::Run)
            .ok_or(EditorError::NotInstalled { label, command });
    }
    let editor = find(id).ok_or_else(|| EditorError::Unknown(id.to_owned()))?;
    let target = request.target.as_str();
    let mut position = request.position;
    if editor.id == "zed"
        && let Some(line) = position.and_then(|p| p.line)
    {
        // Zed resolves existing paths before positions, so ambiguous spellings stay literal.
        let column = position
            .and_then(|p| p.column)
            .map(|c| format!(":{c}"))
            .unwrap_or_default();
        let collision = has_numeric_colon_segment(target)
            || Path::new(&format!("{target}:{line}{column}")).exists();
        if collision {
            position = Some(Position::default());
        }
    }
    if !editor.commands.is_empty() {
        let resolved = resolve_editor(editor, env).ok_or(EditorError::NotInstalled {
            label: editor.label,
            command: editor.commands[0],
        })?;
        let is_directory = editor.style == Goto && Path::new(target).is_dir();
        let mut args = resolved.base_args;
        args.extend(editor_args(
            editor,
            target,
            is_directory,
            request.project_root.as_deref(),
            position,
        ));
        return Ok(Plan::Run(Launch {
            program: resolved.command,
            args,
            raw_arg: None,
            console: false,
            cwd: None,
        }));
    }
    if !env.windows && !(cfg!(target_os = "linux") && env.screen) {
        return Err(EditorError::NoFileManager);
    }
    // Explorer answers a missing path by opening its default folder.
    if !Path::new(target).exists() {
        return Err(EditorError::TargetMissing(target.to_owned()));
    }
    if !env.windows {
        let path = target.to_owned();
        return Ok(Plan::Files(if request.reveal {
            Step::Select { path }
        } else {
            // A file opened with the file manager opens in its own program.
            let verb = Path::new(target).is_dir().then(|| "open".to_owned());
            Step::Verb { verb, path }
        }));
    }
    Ok(Plan::Files(if request.reveal {
        file_manager::reveal(target, &env.folders)
    } else if Path::new(target).is_dir() {
        file_manager::open_folder(target, &env.folders)
    } else {
        // A file opened with the file manager opens in its own program.
        Step::Verb {
            verb: None,
            path: target.replace('/', "\\"),
        }
    }))
}

/// `:digits` followed by `:` or the end, anywhere in `text` (Zed's ambiguous spellings).
fn has_numeric_colon_segment(text: &str) -> bool {
    text.match_indices(':').any(|(i, _)| {
        let rest = &text[i + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0 && matches!(rest.as_bytes().get(digits), None | Some(b':'))
    })
}

/// cmd shims reparse their arguments after escaping is gone; control characters and quotes can
/// expose shell operators.
pub fn is_unsafe_shim_arg(arg: &str) -> bool {
    arg.chars().any(|c| c < ' ' || c == '\u{7f}' || c == '"')
}

/// Starts `launch` and returns at once; the editor outlives Ochre.
pub fn spawn(launch: &Launch) -> Result<(), EditorError> {
    let shim = launch.program.extension().is_some_and(|e| {
        let e = e.to_string_lossy().to_lowercase();
        e == "cmd" || e == "bat"
    });
    if shim && launch.args.iter().any(|a| is_unsafe_shim_arg(a)) {
        return Err(EditorError::UnsafeArgument);
    }
    #[cfg(target_os = "linux")]
    return crate::linux::spawn::detached(&launch.program, &launch.args, launch.cwd.as_deref())
        .map_err(|source| EditorError::Spawn {
            command: launch.program.display().to_string(),
            source,
        });
    #[cfg(not(target_os = "linux"))]
    spawn_job(launch, shim)
}

#[cfg(not(target_os = "linux"))]
fn spawn_job(launch: &Launch, shim: bool) -> Result<(), EditorError> {
    let build = |breakaway: bool| {
        let mut command = std::process::Command::new(&launch.program);
        if !launch.console {
            command
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
        }
        command
            .args(&launch.args)
            // An inherited ELECTRON_RUN_AS_NODE makes Electron editors run as Node and exit.
            .env_remove("ELECTRON_RUN_AS_NODE");
        if let Some(cwd) = &launch.cwd {
            command.current_dir(cwd);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if let Some(raw) = &launch.raw_arg {
                command.raw_arg(raw);
            }
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            const NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            // A shim needs its console hidden, so only plain programs are detached.
            let mut flags = if shim {
                CREATE_NO_WINDOW
            } else if launch.console {
                CREATE_NEW_CONSOLE | NEW_PROCESS_GROUP
            } else {
                DETACHED_PROCESS | NEW_PROCESS_GROUP
            };
            if breakaway {
                // Ochre's job object kills its children when it exits; an editor must not die
                // with it.
                flags |= BREAKAWAY_FROM_JOB;
            }
            command.creation_flags(flags);
        }
        #[cfg(not(windows))]
        let _ = (breakaway, &launch.raw_arg);
        command
    };
    match build(true).spawn() {
        Ok(_) => Ok(()),
        // A breakaway the job does not allow is refused; start inside it rather than not at all.
        Err(first) => build(false)
            .spawn()
            .map(|_| ())
            .map_err(|_| EditorError::Spawn {
                command: launch.program.display().to_string(),
                source: first,
            }),
    }
}

/// `OCHRE_OPEN_DRY_RUN=1`: what would be opened is only printed, for headless checks.
fn dry_run(what: &impl std::fmt::Debug) -> bool {
    let dry = std::env::var_os("OCHRE_OPEN_DRY_RUN").is_some_and(|v| v == "1");
    if dry {
        eprintln!("would open: {what:?}");
    }
    dry
}

/// Opens `request` in editor `id`, one of the catalog or of the `added` programs.
pub fn open(
    id: &str,
    request: &OpenRequest,
    added: &[ochre_wire::editors::Program],
) -> Result<(), EditorError> {
    carry_out(match added.iter().find(|p| p.id == id) {
        Some(program) if find(id).is_none() => {
            Plan::Run(crate::programs::launch(program, request)?)
        }
        // Before the plan: it looks at the target, and looking at a share signs in to its server.
        _ if barred() && find(id).is_some() => {
            return Err(EditorError::InTest(format!("{id}, {request:?}")));
        }
        _ => plan(id, request, &Env::from_process())?,
    })
}

/// Shows a file of this computer in its folder. Blocks for the shell's answer: call it off the UI
/// thread.
pub fn reveal(path: &Path) -> Result<(), EditorError> {
    open(
        FILE_MANAGER,
        &OpenRequest {
            target: path.to_string_lossy().into_owned(),
            reveal: true,
            ..OpenRequest::default()
        },
        &[],
    )
}

fn carry_out(plan: Plan) -> Result<(), EditorError> {
    if barred() {
        return Err(EditorError::InTest(format!("{plan:?}")));
    }
    if dry_run(&plan) {
        return Ok(());
    }
    match plan {
        Plan::Run(launch) => spawn(&launch),
        Plan::Files(Step::Handover { program, raw_arg }) => spawn(&Launch {
            program,
            args: Vec::new(),
            raw_arg: Some(raw_arg),
            console: false,
            cwd: None,
        }),
        #[cfg(windows)]
        Plan::Files(Step::Verb { verb, path }) => {
            crate::win::shell::run_verb(verb, path).map_err(EditorError::FileManager)
        }
        #[cfg(windows)]
        Plan::Files(Step::Select { path }) => {
            crate::win::shell::select(path).map_err(EditorError::FileManager)
        }
        #[cfg(target_os = "linux")]
        Plan::Files(Step::Select { path }) => {
            crate::linux::files::select(&path).map_err(EditorError::FileManager)
        }
        #[cfg(target_os = "linux")]
        Plan::Files(Step::Verb { verb, path }) => match verb {
            Some(_) => crate::linux::files::open_folder(&path),
            None => crate::linux::spawn::open(&path),
        }
        .map_err(EditorError::FileManager),
        #[cfg(not(any(windows, target_os = "linux")))]
        Plan::Files(_) => Err(EditorError::NoFileManager),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor_by(id: &str) -> &'static Editor {
        find(id).expect("editor")
    }

    fn args(
        id: &str,
        target: &str,
        dir: bool,
        root: Option<&str>,
        pos: Option<Position>,
    ) -> Vec<String> {
        editor_args(editor_by(id), target, dir, root, pos)
    }

    fn at(line: u32, column: Option<u32>) -> Option<Position> {
        Some(Position {
            line: Some(line),
            column,
        })
    }

    #[test]
    fn goto_editors_take_positions_folders_and_numeric_segments_like_t3() {
        assert_eq!(
            args("vscode", "C:\\a\\b.rs", false, None, None),
            ["C:\\a\\b.rs"]
        );
        assert_eq!(
            args("vscode", "C:\\a\\b.rs:12:3", false, None, None),
            ["--goto", "C:\\a\\b.rs:12:3"]
        );
        assert_eq!(
            args("vscode", "C:\\a\\b.rs", false, None, at(7, Some(2))),
            ["--goto", "C:\\a\\b.rs:7:2"]
        );
        // A folder wins over a position, and always opens in a new window.
        assert_eq!(
            args("vscode", "C:\\a\\build:2026", true, None, None),
            ["--new-window", "C:\\a\\build:2026"]
        );
        // A numeric segment inside the filename cannot take a --goto.
        assert_eq!(
            args("vscode", "C:\\a\\x:12", false, None, at(3, None)),
            ["C:\\a\\x:12"]
        );
        // An exact path with no position is opened plainly.
        assert_eq!(
            args(
                "cursor",
                "C:\\a\\b.rs",
                false,
                None,
                Some(Position::default())
            ),
            ["C:\\a\\b.rs"]
        );
    }

    #[test]
    fn zed_gets_the_positioned_path_and_jetbrains_get_flags() {
        assert_eq!(
            args("zed", "C:\\a\\b.rs:4:9", false, None, None),
            ["C:\\a\\b.rs:4:9"]
        );
        assert_eq!(args("zed", "C:\\a", true, None, None), ["C:\\a"]);
        assert_eq!(
            args("idea", "C:\\p\\b.rs:4:9", false, Some("C:\\p"), None),
            ["C:\\p", "--line", "4", "--column", "8", "C:\\p\\b.rs"]
        );
        assert_eq!(
            args("idea", "C:\\p\\b.rs", false, Some("C:\\p"), at(2, None)),
            ["C:\\p", "--line", "2", "C:\\p\\b.rs"]
        );
        // A folder target is not positioned, so it does not open as a second project.
        assert_eq!(args("idea", "C:\\p", true, Some("C:\\p"), None), ["C:\\p"]);
        assert_eq!(
            args("idea", "C:\\p\\b.rs", false, None, at(1, Some(1))),
            ["--line", "1", "--column", "0", "C:\\p\\b.rs"]
        );
    }

    #[test]
    fn suffix_parsing_takes_the_shortest_path_with_a_numeric_tail() {
        assert_eq!(parse_suffix("a.rs:12"), Some(("a.rs".into(), 12, None)));
        assert_eq!(
            parse_suffix("a.rs:12:3"),
            Some(("a.rs".into(), 12, Some(3)))
        );
        assert_eq!(parse_suffix("a:1:2:3"), Some(("a:1".into(), 2, Some(3))));
        assert_eq!(parse_suffix("C:\\a.rs"), None);
        assert_eq!(parse_suffix(":5"), None);
        assert!(has_numeric_colon_segment("a:12:b") && has_numeric_colon_segment("a:12"));
        assert!(!has_numeric_colon_segment("C:\\a.rs") && !has_numeric_colon_segment("a:12b"));
        assert!(
            is_js_number("12") && is_js_number("") && is_js_number("0x1f") && is_js_number("1e3")
        );
        assert!(!is_js_number("C") && !is_js_number("inf") && !is_js_number("\\x"));
    }

    #[test]
    fn a_test_opens_nothing() {
        let here = std::env::current_exe().expect("a program");
        for (id, reveal) in [
            ("vscode", false),
            (FILE_MANAGER, false),
            (FILE_MANAGER, true),
        ] {
            let request = OpenRequest {
                target: here.to_string_lossy().into_owned(),
                reveal,
                ..OpenRequest::default()
            };
            let refused = open(id, &request, &[]);
            assert!(matches!(refused, Err(EditorError::InTest(_))), "{id}");
        }
        assert!(matches!(reveal(&here), Err(EditorError::InTest(_))));
        let own = ochre_wire::editors::Program {
            id: "custom-1".into(),
            path: here.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let refused = open("custom-1", &OpenRequest::default(), &[own]);
        assert!(matches!(refused, Err(EditorError::InTest(_))));
    }

    #[test]
    fn shim_arguments_with_quotes_or_control_characters_are_unsafe() {
        assert!(
            is_unsafe_shim_arg("a\"b")
                && is_unsafe_shim_arg("a\nb")
                && is_unsafe_shim_arg("a\u{7f}")
        );
        assert!(!is_unsafe_shim_arg("C:\\Users\\me\\a b.rs"));
        let launch = Launch {
            program: PathBuf::from("code.cmd"),
            args: vec!["x\" & calc".into()],
            raw_arg: None,
            console: false,
            cwd: None,
        };
        assert!(matches!(spawn(&launch), Err(EditorError::UnsafeArgument)));
    }

    #[test]
    fn pathext_defaults_and_normalizes() {
        assert_eq!(parse_pathext(None), [".COM", ".EXE", ".BAT", ".CMD"]);
        assert_eq!(parse_pathext(Some(".exe; cmd ;;.EXE")), [".EXE", ".CMD"]);
        assert_eq!(parse_pathext(Some(" ; ")), [".COM", ".EXE", ".BAT", ".CMD"]);
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use super::*;
        use crate::linux::entries::testing::Desk;

        fn env(desk: &Desk) -> Env {
            Env {
                path: desk.dirs.path.clone(),
                home: Some(desk.dirs.home.clone()),
                screen: true,
                ..Env::default()
            }
        }

        fn found(id: &str, env: &Env) -> Option<String> {
            let found = resolve_editor(editor_by(id), env)?.command;
            let home = env.home.as_ref()?;
            let found = found.strip_prefix(home).unwrap_or(&found);
            Some(found.to_string_lossy().into_owned())
        }

        #[test]
        fn editors_are_found_on_path_in_flatpaks_and_in_toolbox() {
            let desk = Desk::new();
            let env = env(&desk);
            assert_eq!(found("vscode", &env), None);
            desk.program("bin/com.visualstudio.code");
            assert_eq!(
                found("vscode", &env).as_deref(),
                Some("bin/com.visualstudio.code")
            );
            // Its own command wins.
            desk.program("bin/code");
            assert_eq!(found("vscode", &env).as_deref(), Some("bin/code"));
            desk.write("bin/cursor", "not a program");
            assert_eq!(found("cursor", &env), None);
            desk.program("bin/zeditor");
            assert_eq!(found("zed", &env).as_deref(), Some("bin/zeditor"));

            let toolbox = ".local/share/JetBrains/Toolbox";
            desk.program(&format!("{toolbox}/scripts/idea2"));
            assert!(found("idea", &env).is_some_and(|p| p.ends_with("scripts/idea2")));
            desk.program(&format!("{toolbox}/apps/intellij/bin/idea.sh"));
            assert!(found("idea", &env).is_some_and(|p| p.ends_with("bin/idea.sh")));
            desk.program(&format!("{toolbox}/scripts/idea"));
            assert!(found("idea", &env).is_some_and(|p| p.ends_with("scripts/idea")));
        }

        #[test]
        fn the_event_daemon_of_zfs_is_not_an_editor() {
            let desk = Desk::new();
            let sbin = desk.program("sbin/zed");
            let env = Env {
                path: vec![desk.dir.path().join("sbin"), desk.dir.path().join("bin")],
                ..env(&desk)
            };
            assert!(sbin.exists());
            assert_eq!(found("zed", &env), None);
            desk.program("bin/zed");
            desk.program("libexec/zed-editor");
            assert_eq!(found("zed", &env).as_deref(), Some("bin/zed"));
        }

        #[test]
        fn the_file_manager_needs_a_screen_and_a_target() {
            let desk = Desk::new();
            let file = desk.write("a b.txt", "x").display().to_string();
            let ask = |target: &str, reveal: bool, screen: bool| {
                let request = OpenRequest {
                    target: target.to_owned(),
                    reveal,
                    ..OpenRequest::default()
                };
                let env = Env {
                    screen,
                    ..env(&desk)
                };
                plan(FILE_MANAGER, &request, &env)
            };
            let select = Plan::Files(Step::Select { path: file.clone() });
            assert_eq!(ask(&file, true, true).expect("reveal"), select);
            let folder = desk.dir.path().display().to_string();
            assert_eq!(
                ask(&folder, false, true).expect("folder"),
                Plan::Files(Step::Verb {
                    verb: Some("open".into()),
                    path: folder.clone()
                })
            );
            assert!(matches!(
                ask("/no/such", true, true),
                Err(EditorError::TargetMissing(_))
            ));
            assert!(matches!(
                ask(&folder, false, false),
                Err(EditorError::NoFileManager)
            ));
        }
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::fs;

        fn run(id: &str, request: &OpenRequest, env: &Env) -> Launch {
            match plan(id, request, env).expect("plan") {
                Plan::Run(launch) => launch,
                Plan::Files(step) => panic!("{step:?} is not a program"),
            }
        }

        /// A PATH of one temp folder holding fake shims.
        fn env_with(dir: &Path) -> Env {
            Env {
                windows: true,
                path: vec![dir.to_path_buf()],
                pathext: parse_pathext(None),
                local_app_data: Some(dir.join("Local")),
                program_files: vec![dir.join("PF")],
                folders: Handlers::default(),
                home: None,
                screen: true,
            }
        }

        fn touch(path: &Path) {
            fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            fs::write(path, "@echo off\r\n").expect("file");
        }

        #[test]
        fn path_lookup_uses_pathext_and_skips_non_executables() {
            let dir = tempfile::tempdir().expect("tmp");
            touch(&dir.path().join("code.cmd"));
            touch(&dir.path().join("notes.txt"));
            let env = env_with(dir.path());
            let found = resolve_command_path("code", &env).expect("code");
            assert!(found.to_string_lossy().to_lowercase().ends_with("code.cmd"));
            assert!(resolve_command_path("notes", &env).is_none());
            assert!(resolve_command_path("missing", &env).is_none());
            assert_eq!(available(&env), ["vscode", "file-manager"]);
        }

        #[test]
        fn a_missing_editor_is_reported_with_its_command() {
            let dir = tempfile::tempdir().expect("tmp");
            let env = env_with(dir.path());
            let request = OpenRequest {
                target: "C:\\p".into(),
                ..OpenRequest::default()
            };
            let error = plan("cursor", &request, &env).expect_err("not installed");
            assert!(error.to_string().contains("`cursor`"), "{error}");
            assert!(matches!(
                plan("nano", &request, &env),
                Err(EditorError::Unknown(_))
            ));
        }

        #[test]
        fn plans_carry_base_args_and_the_resolved_shim() {
            let dir = tempfile::tempdir().expect("tmp");
            touch(&dir.path().join("cursor.cmd"));
            touch(&dir.path().join("code.cmd"));
            let env = env_with(dir.path());
            let file = dir.path().join("a.rs");
            fs::write(&file, "x").expect("file");
            let request = OpenRequest {
                target: format!("{}:5", file.display()),
                ..OpenRequest::default()
            };
            let launch = run("cursor", &request, &env);
            assert_eq!(launch.args[0], "--classic");
            assert_eq!(launch.args[1], "--goto");
            assert!(
                launch.program.ends_with("cursor.cmd") || launch.program.ends_with("cursor.CMD")
            );
            // A folder opens in a new window.
            let folder = OpenRequest {
                target: dir.path().display().to_string(),
                ..OpenRequest::default()
            };
            let launch = run("vscode", &folder, &env);
            assert_eq!(launch.args[0], "--new-window");
        }

        #[test]
        fn windows_fallbacks_find_editors_that_are_not_on_path() {
            let dir = tempfile::tempdir().expect("tmp");
            let env = Env {
                path: vec![],
                ..env_with(dir.path())
            };
            touch(
                &dir.path()
                    .join("Local/Programs/Microsoft VS Code/bin/code.cmd"),
            );
            touch(&dir.path().join("Local/JetBrains/Toolbox/scripts/idea.cmd"));
            touch(
                &dir.path()
                    .join("Local/JetBrains/Toolbox/scripts/rider2.cmd"),
            );
            touch(
                &dir.path()
                    .join("PF/JetBrains/WebStorm 2025.1/bin/webstorm64.exe"),
            );
            let got = |id: &str| resolve_editor(editor_by(id), &env).map(|r| r.command);
            assert!(
                got("vscode")
                    .is_some_and(|p| p.ends_with("bin/code.cmd") || p.ends_with("bin\\code.cmd"))
            );
            assert!(got("idea").is_some_and(|p| p.to_string_lossy().contains("Toolbox")));
            // Toolbox's numbered script is tried after the canonical ones.
            assert!(got("rider").is_some_and(|p| p.to_string_lossy().contains("rider2")));
            assert!(
                got("webstorm").is_some_and(|p| p.to_string_lossy().contains("WebStorm 2025.1"))
            );
            assert!(got("cursor").is_none());
        }

        #[test]
        fn zed_prefers_a_stable_install_over_a_preview_one_ahead_of_it_on_path() {
            let dir = tempfile::tempdir().expect("tmp");
            touch(&dir.path().join("zed-preview/zed.exe"));
            touch(&dir.path().join("zed-stable/zed.exe"));
            let env = Env {
                path: vec![
                    dir.path().join("zed-preview"),
                    dir.path().join("zed-stable"),
                ],
                ..env_with(dir.path())
            };
            let resolved = resolve_editor(editor_by("zed"), &env).expect("zed");
            assert!(resolved.command.to_string_lossy().contains("zed-stable"));
            let only_preview = Env {
                path: vec![dir.path().join("zed-preview")],
                ..env_with(dir.path())
            };
            let resolved = resolve_editor(editor_by("zed"), &only_preview).expect("zed");
            assert!(resolved.command.to_string_lossy().contains("zed-preview"));
            assert!(is_prerelease_zed_path(Path::new(
                "C:\\x\\Zed Nightly\\zed.exe"
            )));
            assert!(!is_prerelease_zed_path(Path::new(
                "C:\\zedpreview\\Zed\\zed.exe"
            )));
        }

        #[test]
        fn kiro_drops_its_ide_argument_only_for_the_ide_launcher() {
            let dir = tempfile::tempdir().expect("tmp");
            touch(&dir.path().join("Kiro/resources/app/bin/kiro.cmd"));
            let ide = Env {
                path: vec![dir.path().join("Kiro/resources/app/bin")],
                ..env_with(dir.path())
            };
            assert_eq!(
                resolve_editor(editor_by("kiro"), &ide)
                    .expect("kiro")
                    .base_args,
                Vec::<String>::new()
            );
            touch(&dir.path().join("cli/bin/kiro.cmd"));
            let router = Env {
                path: vec![dir.path().join("cli/bin")],
                ..env_with(dir.path())
            };
            assert_eq!(
                resolve_editor(editor_by("kiro"), &router)
                    .expect("kiro")
                    .base_args,
                ["ide"]
            );
        }

        #[test]
        fn the_file_manager_asks_the_folder_handler_and_checks_that_the_target_is_there() {
            let dir = tempfile::tempdir().expect("tmp");
            let env = env_with(dir.path());
            let file = dir.path().join("a, b's.txt");
            fs::write(&file, "x").expect("file");
            let ask = |target: &Path, reveal: bool| {
                plan(
                    FILE_MANAGER,
                    &OpenRequest {
                        target: target.display().to_string(),
                        reveal,
                        ..OpenRequest::default()
                    },
                    &env,
                )
            };
            let verb = |verb: Option<&str>, path: &Path| {
                Plan::Files(Step::Verb {
                    verb: verb.map(str::to_owned),
                    path: path.display().to_string(),
                })
            };
            assert_eq!(
                ask(dir.path(), false).expect("folder"),
                verb(Some("open"), dir.path())
            );
            assert_eq!(ask(&file, false).expect("file"), verb(None, &file));
            assert_eq!(
                ask(&file, true).expect("reveal"),
                Plan::Files(Step::Select {
                    path: file.display().to_string()
                })
            );
            for reveal in [true, false] {
                assert!(matches!(
                    ask(&dir.path().join("nope.txt"), reveal),
                    Err(EditorError::TargetMissing(_))
                ));
            }
        }
    }
}
