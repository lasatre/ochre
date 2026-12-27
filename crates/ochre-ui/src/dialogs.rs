//! The system's file dialogs. On Linux they come from the desktop portal; where none runs (a bare
//! window manager), `zenity` or `kdialog` asks instead, and without those the person is told.

use std::path::PathBuf;

use rune::{FileDialogOptions, Tx};

use crate::app::AppState;
use crate::machines::for_here;

/// What was picked: `None` when the person closed the dialog.
pub(crate) type Picked<T> = Result<Option<T>, String>;

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Ask {
    File,
    Files,
    Folder,
    Save,
}

pub(crate) fn open_file(
    tx: &mut Tx,
    options: FileDialogOptions,
    answer: impl FnOnce(&mut AppState, Picked<PathBuf>) + Send + 'static,
) {
    let again = options.clone();
    tx.open_file(
        options,
        for_here(move |state: &mut AppState, picked, _| {
            answer_or_ask(state, Ask::File, again, one(picked), first(answer));
        }),
    );
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_files(
    tx: &mut Tx,
    options: FileDialogOptions,
    answer: impl FnOnce(&mut AppState, Picked<Vec<PathBuf>>) + Send + 'static,
) {
    let again = options.clone();
    tx.open_files(
        options,
        for_here(
            move |state: &mut AppState, picked: rune::FileDialogFilesResult, _| {
                let picked = picked.map_err(|e| e.to_string());
                answer_or_ask(state, Ask::Files, again, picked, answer);
            },
        ),
    );
}

pub(crate) fn open_folder(
    tx: &mut Tx,
    options: FileDialogOptions,
    answer: impl FnOnce(&mut AppState, Picked<PathBuf>) + Send + 'static,
) {
    let again = options.clone();
    tx.open_folder(
        options,
        for_here(move |state: &mut AppState, picked, _| {
            answer_or_ask(state, Ask::Folder, again, one(picked), first(answer));
        }),
    );
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_file(
    tx: &mut Tx,
    mut options: FileDialogOptions,
    answer: impl FnOnce(&mut AppState, Picked<PathBuf>) + Send + 'static,
) {
    options.file_name = options.file_name.map(|name| plain_name(&name));
    let again = options.clone();
    tx.save_file(
        options,
        for_here(move |state: &mut AppState, picked, _| {
            answer_or_ask(state, Ask::Save, again, one(picked), first(answer));
        }),
    );
}

/// The file name a save dialog proposes for `name`, which a host may have made up: no folder, and
/// nothing that makes it read as another kind of file than it is.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn plain_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let unfit = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
            || cfg!(windows) && matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
    };
    let name: String = last.chars().filter(|c| !unfit(*c)).collect();
    let name = name.trim().trim_end_matches(['.', ' ']);
    if name.is_empty() { "file" } else { name }.to_owned()
}

/// Hands over the pick; what the person picked, a window of another machine may use.
fn give(
    state: &mut AppState,
    picked: Picked<Vec<PathBuf>>,
    answer: impl FnOnce(&mut AppState, Picked<Vec<PathBuf>>),
) {
    if let Ok(Some(paths)) = &picked {
        state.platform.user_chose(paths);
    }
    answer(state, picked);
}

/// The pick itself, for a caller without a place for the error: Linux shows it as a notice.
pub(crate) fn told<T>(state: &mut AppState, picked: Picked<T>) -> Option<T> {
    match picked {
        Ok(picked) => picked,
        Err(error) => {
            if cfg!(target_os = "linux") {
                state.toast(
                    ochre_i18n::t!("Could not open file"),
                    Some(error),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
            }
            None
        }
    }
}

fn one<E: std::fmt::Display>(picked: Result<Option<PathBuf>, E>) -> Picked<Vec<PathBuf>> {
    picked
        .map(|path| path.map(|path| vec![path]))
        .map_err(|e| e.to_string())
}

fn first(
    answer: impl FnOnce(&mut AppState, Picked<PathBuf>) + Send + 'static,
) -> impl FnOnce(&mut AppState, Picked<Vec<PathBuf>>) + Send + 'static {
    move |state, picked| {
        answer(
            state,
            picked.map(|paths| paths.and_then(|paths| paths.into_iter().next())),
        );
    }
}

#[cfg(not(target_os = "linux"))]
fn answer_or_ask(
    state: &mut AppState,
    _: Ask,
    _: FileDialogOptions,
    picked: Picked<Vec<PathBuf>>,
    answer: impl FnOnce(&mut AppState, Picked<Vec<PathBuf>>) + Send + 'static,
) {
    give(state, picked, answer);
}

#[cfg(target_os = "linux")]
fn answer_or_ask(
    state: &mut AppState,
    ask: Ask,
    options: FileDialogOptions,
    picked: Picked<Vec<PathBuf>>,
    answer: impl FnOnce(&mut AppState, Picked<Vec<PathBuf>>) + Send + 'static,
) {
    let Err(error) = picked else {
        give(state, picked, answer);
        return;
    };
    // No dialog comes up on the computer the tests run on.
    if cfg!(test) {
        give(state, Err(error), answer);
        return;
    }
    let (sender, wake) = (state.sender.clone(), state.wake.clone());
    state.platform.spawn_blocking(Box::new(move || {
        let picked = programs::ask(ask, &options).unwrap_or_else(|| {
            Err(format!(
                "{error}. Install xdg-desktop-portal, zenity or kdialog."
            ))
        });
        let apply: Box<dyn FnOnce(&mut AppState) + Send> =
            Box::new(move |state| give(state, picked, answer));
        if sender.send(crate::app::Incoming::Settings(apply)).is_ok() {
            wake();
        }
    }));
}

#[cfg(target_os = "linux")]
mod programs {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    use super::{Ask, FileDialogOptions, Picked};

    /// Blocks until the person answers; `None` where neither program is installed.
    pub(super) fn ask(ask: Ask, options: &FileDialogOptions) -> Option<Picked<Vec<PathBuf>>> {
        [
            ("zenity", zenity(ask, options)),
            ("kdialog", kdialog(ask, options)),
        ]
        .into_iter()
        .find_map(|(program, args)| {
            let out = Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .output()
                .ok()?;
            Some(match out.status.code() {
                Some(0) => Ok(Some(paths(out.stdout)).filter(|paths| !paths.is_empty())),
                // Both answer 1 when the dialog is cancelled.
                Some(1) => Ok(None),
                _ => Err(format!(
                    "{program}: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )),
            })
        })
    }

    pub(super) fn paths(out: Vec<u8>) -> Vec<PathBuf> {
        out.split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| PathBuf::from(OsString::from_vec(line.to_vec())))
            .collect()
    }

    /// Where the dialog starts: a trailing slash makes zenity open the folder itself.
    fn start(options: &FileDialogOptions) -> Option<OsString> {
        let file = options.file_name.clone().unwrap_or_default();
        match &options.directory {
            Some(folder) => Some(folder.join(file).into_os_string()),
            None if file.is_empty() => None,
            // The name can be a host's: one that starts with a dash is not an option.
            None if file.starts_with('-') => Some(format!("./{file}").into()),
            None => Some(file.into()),
        }
    }

    pub(super) fn zenity(ask: Ask, options: &FileDialogOptions) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["--file-selection".into()];
        if !options.title.is_empty() {
            args.push(format!("--title={}", options.title).into());
        }
        if let Some(start) = start(options) {
            let mut arg = OsString::from("--filename=");
            arg.push(start);
            args.push(arg);
        }
        match ask {
            Ask::File => {}
            Ask::Files => args.extend(["--multiple".into(), "--separator=\n".into()]),
            Ask::Folder => args.push("--directory".into()),
            // Zenity 4 always asks before overwriting; 3 only does so when told.
            Ask::Save => args.extend(["--save".into(), "--confirm-overwrite".into()]),
        }
        if ask != Ask::Folder {
            args.extend(options.filters.iter().map(|(name, extensions)| {
                format!("--file-filter={name} | {}", globs(extensions)).into()
            }));
        }
        args
    }

    pub(super) fn kdialog(ask: Ask, options: &FileDialogOptions) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        if !options.title.is_empty() {
            args.extend(["--title".into(), options.title.clone().into()]);
        }
        if ask == Ask::Files {
            args.extend(["--multiple".into(), "--separate-output".into()]);
        }
        args.push(
            match ask {
                Ask::File | Ask::Files => "--getopenfilename",
                Ask::Folder => "--getexistingdirectory",
                Ask::Save => "--getsavefilename",
            }
            .into(),
        );
        args.push(start(options).unwrap_or_else(|| ".".into()));
        if ask != Ask::Folder && !options.filters.is_empty() {
            let filters: Vec<String> = options
                .filters
                .iter()
                .map(|(name, extensions)| format!("{name} ({})", globs(extensions)))
                .collect();
            args.push(filters.join("\n").into());
        }
        args
    }

    fn globs(extensions: &[String]) -> String {
        extensions
            .iter()
            .map(|extension| format!("*.{extension}"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_stand_in_dialogs_are_asked_for_the_same_thing() {
        let options = FileDialogOptions {
            title: "Choose".into(),
            directory: Some("/srv/a b".into()),
            file_name: Some("x.json".into()),
            ..Default::default()
        }
        .filter("Theme file", &["json", "jsonc"]);
        assert_eq!(
            programs::zenity(Ask::Save, &options),
            [
                "--file-selection",
                "--title=Choose",
                "--filename=/srv/a b/x.json",
                "--save",
                "--confirm-overwrite",
                "--file-filter=Theme file | *.json *.jsonc",
            ]
        );
        assert_eq!(
            programs::kdialog(Ask::Files, &options),
            [
                "--title",
                "Choose",
                "--multiple",
                "--separate-output",
                "--getopenfilename",
                "/srv/a b/x.json",
                "Theme file (*.json *.jsonc)",
            ]
        );
        let folder = FileDialogOptions {
            directory: Some("/srv".into()),
            ..Default::default()
        };
        assert_eq!(
            programs::zenity(Ask::Folder, &folder),
            ["--file-selection", "--filename=/srv/", "--directory"]
        );
        assert_eq!(
            programs::paths(b"/a b\n/c\n".to_vec()),
            [PathBuf::from("/a b"), PathBuf::from("/c")]
        );
    }
}
