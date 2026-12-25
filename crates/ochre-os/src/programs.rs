//! The programs "Open in" lists besides T3's catalog: the ones added in Settings, and the file
//! manager when a replacement took Explorer's place. Their names and icons come from the program
//! itself, read on the host.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ochre_wire::editors::{EditorInfo, FILE_MANAGER, OpenIn, OpenRequest, Position, Program};

use crate::editors::{EditorError, Launch, file_manager_name, find};
use crate::file_manager::Handlers;

/// Every program there is: the installed ones of the catalog, then the added ones, one whose file
/// is gone marked as missing.
pub fn list(installed: &[&'static str], open_in: &OpenIn, handlers: &Handlers) -> Vec<EditorInfo> {
    let mut out: Vec<EditorInfo> = installed
        .iter()
        .filter_map(|id| {
            #[cfg(target_os = "linux")]
            if *id == crate::editors::TERMINAL {
                let program = terminal()?;
                return Some(EditorInfo {
                    icon: Some(stamp(&program)),
                    ..EditorInfo::new(id, &name_of(&program))
                });
            }
            let editor = find(id)?;
            if editor.id != FILE_MANAGER {
                return Some(EditorInfo::new(editor.id, editor.label));
            }
            Some(match handlers.folder.program().filter(|p| p.is_file()) {
                Some(program) => EditorInfo {
                    icon: Some(stamp(program)),
                    ..EditorInfo::new(FILE_MANAGER, &name_of(program))
                },
                None => EditorInfo::new(FILE_MANAGER, file_manager_name()),
            })
        })
        .collect();
    out.extend(open_in.programs.iter().map(|program| {
        let path = Path::new(&program.path);
        let missing = !runs(path);
        EditorInfo {
            missing,
            icon: (!missing).then(|| stamp(path)),
            ..EditorInfo::new(&program.id, &program.name)
        }
    }));
    out
}

/// Whether `path` is a program that can be started without a shell: a batch file cannot.
pub fn runs(path: &Path) -> bool {
    let kind = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    path.is_absolute()
        && path.is_file()
        && (!cfg!(windows) || matches!(kind.as_deref(), Some("exe" | "com")))
}

/// How an added program is started for `request`.
pub fn launch(program: &Program, request: &OpenRequest) -> Result<Launch, EditorError> {
    let path = PathBuf::from(&program.path);
    if !runs(&path) {
        return Err(EditorError::ProgramMissing {
            name: program.name.clone(),
            path: program.path.clone(),
        });
    }
    let position = request.position.unwrap_or_default();
    let args = arguments(&program.args, &request.target, position);
    #[cfg(target_os = "linux")]
    let (path, args) = started(path, args, &program.args, &request.target);
    Ok(Launch {
        program: path,
        args,
        raw_arg: None,
        console: true,
        #[cfg(target_os = "linux")]
        cwd: Some(folder_of(&request.target)),
        #[cfg(not(target_os = "linux"))]
        cwd: None,
    })
}

/// The user's terminal program.
#[cfg(target_os = "linux")]
pub(crate) fn terminal() -> Option<PathBuf> {
    let dirs = crate::linux::entries::Dirs::from_process();
    crate::linux::terminal::find(&dirs).map(|t| t.program)
}

/// The folder a terminal opens for `target`: a file's own.
#[cfg(target_os = "linux")]
fn folder_of(target: &str) -> PathBuf {
    let path = Path::new(target);
    match path.parent() {
        Some(parent) if !path.is_dir() => parent.to_path_buf(),
        _ => path.to_path_buf(),
    }
}

/// The user's terminal in the folder of `target`.
#[cfg(target_os = "linux")]
pub(crate) fn in_terminal(target: &str) -> Option<Launch> {
    let dirs = crate::linux::entries::Dirs::from_process();
    let terminal = crate::linux::terminal::find(&dirs)?;
    let folder = folder_of(target);
    Some(Launch {
        args: terminal.in_folder(&folder.to_string_lossy()),
        program: terminal.program,
        raw_arg: None,
        console: true,
        cwd: Some(folder),
    })
}

/// What an added program needs beyond its arguments: a desktop entry is no program itself, a
/// terminal takes a folder only its own way, and a text program needs a terminal around it.
#[cfg(target_os = "linux")]
fn started(
    path: PathBuf,
    args: Vec<String>,
    written: &str,
    target: &str,
) -> (PathBuf, Vec<String>) {
    use crate::linux::{entries, spawn, terminal};
    let dirs = entries::Dirs::from_process();
    if path.extension().is_some_and(|e| e == "desktop") {
        let command = entries::Entry::read(&path).map(|e| e.command(target));
        return command
            .and_then(|command| spawn::split(command, &dirs))
            .unwrap_or((path, args));
    }
    let folder = folder_of(target);
    let folder = folder.to_string_lossy();
    if written.trim().is_empty()
        && let Some(own) = terminal::Terminal::of(&path)
    {
        return (path, own.in_folder(&folder));
    }
    if terminal::needed_by(&path, &dirs)
        && let Some(around) = terminal::find(&dirs)
    {
        let args = around.running(&folder, &path, &args);
        return (around.program, args);
    }
    (path, args)
}

/// The arguments written in Settings with the path and the line put in. Each stays one argument
/// however many spaces the path has. Without `{path}` the path comes last.
fn arguments(written: &str, target: &str, position: Position) -> Vec<String> {
    let mut words = split(written);
    if !words.iter().any(|w| w.contains("{path}")) {
        words.push("{path}".into());
    }
    let mut out: Vec<String> = Vec::new();
    // Whether the word before is a flag that waits for its value (`--line`).
    let mut flag = false;
    for word in words {
        let word = match position.line {
            Some(line) => word.replace("{line}", &line.to_string()),
            // With no line, `{path}:{line}` is the path and `--line {line}` is nothing.
            None => {
                let bare = word.replace(":{line}", "");
                if bare.contains("{line}") {
                    if flag && bare == "{line}" {
                        out.pop();
                    }
                    flag = false;
                    continue;
                }
                bare
            }
        };
        flag = word.starts_with('-') && !word.contains(['{', '=']);
        // Last, so a path that holds `{line}` keeps it.
        out.push(word.replace("{path}", target));
    }
    out
}

/// Words apart by spaces; double quotes hold one together. A backslash is a backslash.
fn split(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// The program behind an entry whose icon the host has to read.
fn program_path(id: &str, open_in: &OpenIn, handlers: &Handlers) -> Option<PathBuf> {
    if id == FILE_MANAGER {
        return handlers.folder.program().map(Path::to_path_buf);
    }
    #[cfg(target_os = "linux")]
    if id == crate::editors::TERMINAL {
        return terminal();
    }
    let program = open_in.programs.iter().find(|p| p.id == id)?;
    Some(PathBuf::from(&program.path))
}

/// Changes when the program's file does, so a client reads its icon again only then.
fn stamp(path: &Path) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    path.metadata()
        .and_then(|m| m.modified())
        .ok()
        .hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// The name a program gives itself, else its file's.
fn name_of(program: &Path) -> String {
    #[cfg(windows)]
    let own = crate::win::shell::app_name(&program.to_string_lossy());
    #[cfg(target_os = "linux")]
    let own = {
        let dirs = crate::linux::entries::Dirs::from_process();
        crate::linux::icons::entry_of(program, &dirs).map(|entry| entry.name)
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let own = None::<String>;
    let file = || {
        program
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
    };
    own.or_else(file).unwrap_or_default()
}

type Icons = Vec<(String, Vec<u8>)>;
/// The icons read last, by the program's stamp.
static ICONS: Mutex<Icons> = Mutex::new(Vec::new());
const ICONS_KEPT: usize = 32;

/// The icon of the entry `id` as a small PNG (32 pixels). Reads the program's file: call it off
/// the UI thread.
pub fn icon(id: &str, open_in: &OpenIn, handlers: &Handlers) -> Option<Vec<u8>> {
    let path = program_path(id, open_in, handlers).filter(|p| p.is_file())?;
    let key = stamp(&path);
    let kept = || ICONS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, found)) = kept().iter().find(|(k, _)| *k == key) {
        return Some(found.clone());
    }
    let png = png(&crate::file_icon(&path.to_string_lossy())?)?;
    let mut icons = kept();
    if icons.len() >= ICONS_KEPT {
        icons.remove(0);
    }
    icons.push((key, png.clone()));
    Some(png)
}

fn png(icon: &crate::Image) -> Option<Vec<u8>> {
    let pixels = ::image::RgbaImage::from_raw(icon.width, icon.height, icon.rgba.clone())?;
    let mut out = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut out, ::image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::file_manager::Handler;

    fn at(line: Option<u32>) -> Position {
        Position { line, column: None }
    }

    #[test]
    fn a_path_is_one_argument_and_nothing_in_it_is_read_again() {
        let odd = r#"C:\a b\it's & {line} %PATH%.txt"#;
        assert_eq!(arguments("", odd, at(None)), [odd]);
        assert_eq!(arguments("--reuse", odd, at(Some(3))), ["--reuse", odd]);
        assert_eq!(arguments("{path}", odd, at(Some(3))), [odd]);
        assert_eq!(
            arguments(r#"-d "{path}" --title "my work""#, odd, at(None)),
            ["-d", odd, "--title", "my work"]
        );
    }

    #[test]
    fn a_line_is_put_in_and_leaves_no_trace_without_one() {
        let file = r"C:\a.rs";
        assert_eq!(
            arguments("{path}:{line}", file, at(Some(7))),
            [r"C:\a.rs:7"]
        );
        assert_eq!(arguments("{path}:{line}", file, at(None)), [file]);
        assert_eq!(
            arguments("--line {line} {path}", file, at(Some(7))),
            ["--line", "7", file]
        );
        assert_eq!(arguments("--line {line} {path}", file, at(None)), [file]);
        assert_eq!(arguments("-n{line} {path}", file, at(None)), [file]);
        assert_eq!(arguments("-x -n{line}", file, at(None)), ["-x", file]);
    }

    #[test]
    fn words_split_at_spaces_outside_quotes() {
        assert_eq!(
            split(r#"  a "b c"d  "" C:\x\ "#),
            ["a", "b cd", "", r"C:\x\"]
        );
        assert!(split("  ").is_empty());
    }

    #[test]
    fn an_added_program_that_is_gone_is_listed_as_missing_and_does_not_start() {
        let dir = tempfile::tempdir().expect("tmp");
        let add = |id: &str, file: &str, there: bool| {
            let path = dir.path().join(file);
            if there {
                std::fs::write(&path, "x").expect("file");
            }
            Program {
                id: id.into(),
                name: id.to_uppercase(),
                path: path.display().to_string(),
                args: String::new(),
            }
        };
        let open_in = OpenIn {
            programs: vec![
                add("here", "here.exe", true),
                add("gone", "gone.exe", false),
                add("batch", "batch.cmd", true),
            ],
            ..OpenIn::default()
        };
        let list = list(&["zed", FILE_MANAGER], &open_in, &Handlers::default());
        let seen: Vec<(&str, bool)> = list.iter().map(|e| (e.id.as_str(), e.missing)).collect();
        assert_eq!(
            seen,
            [
                ("zed", false),
                (FILE_MANAGER, false),
                ("here", false),
                ("gone", true),
                // It would need a shell.
                ("batch", cfg!(windows)),
            ]
        );
        assert_eq!(list[1].label, file_manager_name());
        let request = OpenRequest {
            target: "C:\\p".into(),
            ..OpenRequest::default()
        };
        assert!(launch(&open_in.programs[0], &request).is_ok());
        let error = launch(&open_in.programs[1], &request).expect_err("gone");
        assert!(error.to_string().contains("gone.exe"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn a_replacement_lends_the_file_manager_its_name_and_icon() {
        // Any program Windows ships will do as the replacement.
        let handlers = Handlers {
            folder: Handler::Replacement {
                verb: "open".into(),
                program: Some(r"C:\Windows\System32\notepad.exe".into()),
            },
            drive: Handler::Explorer,
        };
        let open_in = OpenIn::default();
        let shown = list(&[FILE_MANAGER], &open_in, &handlers);
        assert_eq!(shown[0].id, FILE_MANAGER);
        // Its own name, not its file's.
        assert!(!["", "Explorer", "notepad"].contains(&shown[0].label.as_str()));
        assert!(shown[0].icon.is_some());
        let png = icon(FILE_MANAGER, &open_in, &handlers).expect("icon");
        assert!(png.starts_with(b"\x89PNG") && png.len() < 16 * 1024);
        assert_eq!(icon(FILE_MANAGER, &open_in, &handlers), Some(png));
        // Explorer's own entry keeps the drawn icon.
        assert_eq!(icon(FILE_MANAGER, &open_in, &Handlers::default()), None);
        // One that was uninstalled without a trace in the registry's class is Explorer's again.
        let gone = Handlers {
            folder: Handler::Replacement {
                verb: "open".into(),
                program: Some(r"C:\no\such\files.exe".into()),
            },
            drive: Handler::Explorer,
        };
        assert_eq!(list(&[FILE_MANAGER], &open_in, &gone)[0].label, "Explorer");
    }
}
