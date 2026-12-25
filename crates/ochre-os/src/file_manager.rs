//! Opening a folder, and showing a file in its folder, in the file manager the computer really
//! uses. A replacement registers itself on the `open` verb of `Folder` (or `Directory`, or
//! `Drive`); the default verb can still belong to Explorer, whose window the replacement then has
//! to catch and swap. So the verb is asked for by name, which reaches the handler directly.
//!
//! [`handler`] and the two choices are pure: they take what the registry says as an argument.

use std::path::{Path, PathBuf};

/// Explorer's own handler of the `open` verb, which takes no command line.
const EXPLORER_DELEGATE: &str = "{11dbb47c-a525-400b-9e80-a54615a090c0}";

/// Replacements that take Explorer's `/select,"path"`, by program name, each with the place that
/// says so. Any other replacement is shown the file's folder.
const TAKES_SELECT: [(&str, &str); 1] = [(
    "rustyfiles.exe",
    "https://github.com/gelenmedya/rustyfiles/issues/848 (since 1.0.9)",
)];

/// Who answers when a folder is opened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Handler {
    #[default]
    Explorer,
    Replacement {
        /// The verb it is registered under: `open`, or one of its own that it made the default.
        verb: String,
        /// Its program; unknown when it is only a COM object. On Linux its desktop entry.
        program: Option<PathBuf>,
    },
}

impl Handler {
    pub fn program(&self) -> Option<&Path> {
        match self {
            Self::Replacement { program, .. } => program.as_deref(),
            Self::Explorer => None,
        }
    }
}

/// The handlers of an ordinary folder and of a drive's root, which are classes of their own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Handlers {
    pub folder: Handler,
    pub drive: Handler,
}

impl Handlers {
    fn of(&self, folder: &str) -> &Handler {
        if is_drive_root(folder) {
            &self.drive
        } else {
            &self.folder
        }
    }
}

/// What to do about a request, carried out by [`crate::editors::open`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// `ShellExecuteExW` with this verb (`None`: the item's default one).
    Verb { verb: Option<String>, path: String },
    /// An Explorer window with the item selected.
    Select { path: String },
    /// The replacement's program, given one argument as Explorer would read it.
    Handover { program: PathBuf, raw_arg: String },
}

/// The handler of a folder (or of a drive's root) as the merged classes of the registry say it.
/// `read` answers a value (`""` is the default one) of a key below `HKEY_CLASSES_ROOT`.
pub fn handler(drive_root: bool, read: &dyn Fn(&str, &str) -> Option<String>) -> Handler {
    let filled = |key: &str, value: &str| {
        read(key, value)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    for class in [if drive_root { "Drive" } else { "Directory" }, "Folder"] {
        // The default may list several verbs, the first of which counts. `none` is Windows' own
        // way to say that the class has no default.
        let default = filled(&format!("{class}\\shell"), "")
            .and_then(|v| v.split(',').next().map(|v| v.trim().to_owned()))
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"));
        for verb in default.into_iter().chain(["open".to_owned()]) {
            let key = format!("{class}\\shell\\{verb}\\command");
            let command = filled(&key, "");
            let delegate = filled(&key, "DelegateExecute");
            if command.is_none() && delegate.is_none() {
                continue;
            }
            if delegate
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(EXPLORER_DELEGATE))
            {
                return Handler::Explorer;
            }
            let program = command.as_deref().and_then(program_of);
            if delegate.is_none() && program.as_deref().is_some_and(is_explorer) {
                return Handler::Explorer;
            }
            return Handler::Replacement { verb, program };
        }
    }
    Handler::Explorer
}

/// Opens `folder` itself.
pub fn open_folder(folder: &str, handlers: &Handlers) -> Step {
    let path = shell_path(folder);
    let verb = match handlers.of(&path) {
        Handler::Explorer => "open".to_owned(),
        Handler::Replacement { verb, .. } => verb.clone(),
    };
    Step::Verb {
        verb: Some(verb),
        path,
    }
}

/// Shows `item` in its folder.
pub fn reveal(item: &str, handlers: &Handlers) -> Step {
    let path = shell_path(item);
    // The root of a drive or share is in no folder.
    let Some(parent) = parent(&path) else {
        return open_folder(&path, handlers);
    };
    match handlers.of(&parent) {
        Handler::Explorer => Step::Select { path },
        // No path of Windows holds a quote, so one that does is not handed over as an argument.
        Handler::Replacement {
            program: Some(program),
            ..
        } if takes_select(program) && !path.contains('"') => Step::Handover {
            program: program.clone(),
            raw_arg: format!("/select,\"{path}\""),
        },
        Handler::Replacement { .. } => open_folder(&parent, handlers),
    }
}

/// The path as the shell takes it: backslashes, no `\\?\`, no slash at the end but a root's.
fn shell_path(path: &str) -> String {
    let path = path.replace('/', "\\");
    let path = match path.strip_prefix(r"\\?\") {
        Some(rest) => match rest.get(..4) {
            Some(unc) if unc.eq_ignore_ascii_case(r"UNC\") => format!(r"\\{}", &rest[4..]),
            _ => rest.to_owned(),
        },
        None => path,
    };
    let trimmed = path.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        format!("{trimmed}\\")
    } else if trimmed.is_empty() {
        path
    } else {
        trimmed.to_owned()
    }
}

fn is_drive_root(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() == 3 && b[0].is_ascii_alphabetic() && &b[1..] == b":\\"
}

/// The folder that holds `path` (one of [`shell_path`]'s), `None` for a drive's or share's root.
fn parent(path: &str) -> Option<String> {
    let at = path.rfind('\\')?;
    if let Some(share) = path.strip_prefix(r"\\") {
        // `\\server\share` is a root.
        return (share.matches('\\').count() > 1).then(|| path[..at].to_owned());
    }
    if is_drive_root(path) {
        return None;
    }
    Some(if at == 2 && path.as_bytes()[1] == b':' {
        path[..3].to_owned()
    } else {
        path[..at].to_owned()
    })
}

/// The program a registered command line starts, quoted or not (`C:\Program Files\x.exe "%1"`).
fn program_of(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let program = if let Some(rest) = command.strip_prefix('"') {
        rest.split('"').next().unwrap_or_default()
    } else {
        let lower = command.to_ascii_lowercase();
        let end = lower
            .match_indices(".exe")
            .map(|(i, _)| i + 4)
            .find(|end| {
                command[*end..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace)
            })
            .or_else(|| command.find(char::is_whitespace))
            .unwrap_or(command.len());
        &command[..end]
    };
    let program = program.trim();
    (!program.is_empty()).then(|| PathBuf::from(program))
}

fn file_name(program: &Path) -> String {
    program
        .to_string_lossy()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn is_explorer(program: &Path) -> bool {
    matches!(file_name(program).as_str(), "explorer.exe" | "explorer")
}

fn takes_select(program: &Path) -> bool {
    let name = file_name(program);
    TAKES_SELECT.iter().any(|(known, _)| *known == name)
}

/// The handlers registered on this computer. `OCHRE_FOLDER_HANDLER` stands in for the registry
/// (`explorer`, or a command line as it would be registered on `Folder`), so a headless check
/// looks the same everywhere.
pub fn registered() -> Handlers {
    if let Ok(pinned) = std::env::var("OCHRE_FOLDER_HANDLER") {
        let read = |key: &str, value: &str| {
            (key == r"Folder\shell\open\command" && value.is_empty()).then(|| pinned.clone())
        };
        return Handlers {
            folder: handler(false, &read),
            drive: handler(true, &read),
        };
    }
    #[cfg(windows)]
    {
        Handlers {
            folder: handler(false, &crate::win::shell::class_value),
            drive: handler(true, &crate::win::shell::class_value),
        }
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::files::registered()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Handlers::default()
    }
}

/// Whether `OCHRE_FOLDER_HANDLER` stands in for what is installed.
pub fn is_pinned() -> bool {
    std::env::var_os("OCHRE_FOLDER_HANDLER").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Windows as it is installed: no default on the two classes, Explorer's object on `Folder`.
    fn stock() -> HashMap<(String, String), String> {
        let mut keys = HashMap::new();
        for (key, value, data) in [
            (r"Directory\shell", "", "none"),
            (r"Drive\shell", "", "none"),
            (r"Folder\shell\open\command", "", r"C:\Windows\Explorer.exe"),
            (
                r"Folder\shell\open\command",
                "DelegateExecute",
                EXPLORER_DELEGATE,
            ),
        ] {
            keys.insert((key.to_owned(), value.to_owned()), data.to_owned());
        }
        keys
    }

    fn with(changes: &[(&str, &str, &str)]) -> Handlers {
        let mut keys = stock();
        for (key, value, data) in changes {
            keys.insert(((*key).to_owned(), (*value).to_owned()), (*data).to_owned());
        }
        let read = |key: &str, value: &str| keys.get(&(key.to_owned(), value.to_owned())).cloned();
        Handlers {
            folder: handler(false, &read),
            drive: handler(true, &read),
        }
    }

    /// A replacement on `Folder` only, registered the documented way.
    fn folder_only(command: &str) -> Handlers {
        with(&[
            (r"Folder\shell\open\command", "", command),
            (r"Folder\shell\open\command", "DelegateExecute", ""),
        ])
    }

    fn verb(verb: &str, path: &str) -> Step {
        Step::Verb {
            verb: Some(verb.into()),
            path: path.into(),
        }
    }

    #[test]
    fn stock_windows_opens_with_the_open_verb_and_selects_in_explorer() {
        let handlers = with(&[]);
        assert_eq!(handlers, Handlers::default());
        assert_eq!(
            open_folder("C:/work/app", &handlers),
            verb("open", r"C:\work\app")
        );
        assert_eq!(
            reveal("C:/work/app/a.txt", &handlers),
            Step::Select {
                path: r"C:\work\app\a.txt".into()
            }
        );
        // Explorer named by its command line alone is Explorer too.
        let plain = with(&[
            (
                r"Folder\shell\open\command",
                "",
                r"%SystemRoot%\Explorer.exe /idlist,%I",
            ),
            (r"Folder\shell\open\command", "DelegateExecute", ""),
        ]);
        assert_eq!(plain, Handlers::default());
        // Nothing readable at all.
        assert_eq!(handler(false, &|_, _| None), Handler::Explorer);
    }

    #[test]
    fn a_replacement_on_folder_is_asked_by_verb_and_handed_a_file_it_can_select() {
        let handlers = folder_only(r#""C:\Tools\rustyfiles\rustyfiles.exe" "%1""#);
        assert_eq!(
            handlers.folder.program(),
            Some(Path::new(r"C:\Tools\rustyfiles\rustyfiles.exe"))
        );
        assert_eq!(open_folder(r"C:\work", &handlers), verb("open", r"C:\work"));
        assert_eq!(
            reveal(r"C:\work\a b, c's.txt", &handlers),
            Step::Handover {
                program: r"C:\Tools\rustyfiles\rustyfiles.exe".into(),
                raw_arg: r#"/select,"C:\work\a b, c's.txt""#.into(),
            }
        );
    }

    #[test]
    fn an_unknown_replacement_opens_the_folder_of_the_file() {
        let handlers = folder_only(r#""C:\Tools\Other Files\other.exe" "%1""#);
        assert_eq!(
            reveal(r"C:\work\a.txt", &handlers),
            verb("open", r"C:\work")
        );
        // One that is only a COM object has no program to name.
        let object = with(&[(
            r"Folder\shell\open\command",
            "DelegateExecute",
            "{00000000-0000-0000-0000-000000000001}",
        )]);
        assert!(matches!(object.folder, Handler::Replacement { .. }));
    }

    #[test]
    fn a_replacement_on_directory_with_its_own_default_verb_is_asked_by_that_verb() {
        let handlers = with(&[
            (r"Directory\shell", "", "opentree,open"),
            (
                r"Directory\shell\opentree\command",
                "",
                r"C:\Program Files\Tree\tree.exe /open %1",
            ),
        ]);
        assert_eq!(
            handlers.folder,
            Handler::Replacement {
                verb: "opentree".into(),
                program: Some(r"C:\Program Files\Tree\tree.exe".into())
            }
        );
        assert_eq!(
            open_folder(r"C:\work", &handlers),
            verb("opentree", r"C:\work")
        );
        // It never registered on drives, which stay with Explorer.
        assert_eq!(handlers.drive, Handler::Explorer);
        assert_eq!(open_folder("C:/", &handlers), verb("open", r"C:\"));
        assert_eq!(
            reveal(r"C:\a.txt", &handlers),
            Step::Select {
                path: r"C:\a.txt".into()
            }
        );
    }

    #[test]
    fn a_default_verb_without_a_command_falls_through() {
        let handlers = with(&[(r"Directory\shell", "", "gone")]);
        assert_eq!(handlers.folder, Handler::Explorer);
    }

    #[test]
    fn a_drive_root_is_its_own_class_and_is_in_no_folder() {
        let handlers = with(&[(
            r"Drive\shell\open\command",
            "",
            r#""D:\fm\drives.exe" "%1""#,
        )]);
        assert_eq!(handlers.folder, Handler::Explorer);
        assert_eq!(
            handlers.drive.program(),
            Some(Path::new(r"D:\fm\drives.exe"))
        );
        assert_eq!(reveal(r"C:\", &handlers), verb("open", r"C:\"));
        assert_eq!(reveal(r"C:\a.txt", &handlers), verb("open", r"C:\"));
        let handlers = folder_only(r#""C:\rustyfiles.exe" "%1""#);
        // `"C:\"` would escape the quote: a root is opened, never selected.
        assert_eq!(reveal("C:", &handlers), verb("open", r"C:\"));
    }

    #[test]
    fn odd_paths_keep_their_characters() {
        let handlers = folder_only(r#""C:\rustyfiles.exe" "%1""#);
        for (given, shown) in [
            (
                r"C:\work\it’s 100% & done^.txt",
                r"C:\work\it’s 100% & done^.txt",
            ),
            (r"C:\work\日本語\é.txt", r"C:\work\日本語\é.txt"),
            (
                r"\\server\share\dir\a, b.txt",
                r"\\server\share\dir\a, b.txt",
            ),
            (r"\\?\UNC\server\share\a.txt", r"\\server\share\a.txt"),
            (r"\\?\C:\work\a.txt", r"C:\work\a.txt"),
            (r"C:\work\folder\", r"C:\work\folder"),
        ] {
            let Step::Handover { raw_arg, .. } = reveal(given, &handlers) else {
                panic!("{given} was not handed over");
            };
            assert_eq!(raw_arg, format!("/select,\"{shown}\""));
        }
        assert_eq!(
            reveal(r"\\server\share", &handlers),
            verb("open", r"\\server\share")
        );
        // A quote cannot be in a real path; if one is, it does not reach a command line.
        assert_eq!(
            reveal(r#"C:\work\a" b"#, &handlers),
            verb("open", r"C:\work")
        );
    }

    #[test]
    fn commands_name_their_program_quoted_or_not() {
        for (command, program) in [
            (r#""C:\a b\x.exe" "%1""#, r"C:\a b\x.exe"),
            (r"C:\a b\x.exe %1", r"C:\a b\x.exe"),
            (r"C:\my.exe.d\x.exe", r"C:\my.exe.d\x.exe"),
            ("fm %1", "fm"),
        ] {
            assert_eq!(program_of(command), Some(PathBuf::from(program)));
        }
        assert_eq!(program_of(r#""""#), None);
    }
}
