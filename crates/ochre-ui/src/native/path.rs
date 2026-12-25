//! "Add to PATH" on this machine (T3's `CliCommandSettingsRow`): whether the app's folder is
//! already on the user's PATH, and appending it. On Linux a link in `~/.local/bin`, which is on
//! the PATH of every current distribution, since no one place sets the PATH there.

use std::path::{Path, PathBuf};

/// For checks that must look the same on every machine.
fn hidden() -> bool {
    cfg!(debug_assertions) && std::env::var_os("OCHRE_NO_CLI_PATH_ROW").is_some()
}

#[cfg(any(windows, test))]
fn same(a: &str, b: &Path) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_matches('"')
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    !a.trim().is_empty() && norm(a) == norm(&b.to_string_lossy())
}

/// Whether `dir` is one of the folders in a PATH value (`%VARIABLES%` expanded from the
/// environment).
#[cfg(any(windows, test))]
fn listed(path: &str, dir: &Path) -> bool {
    path.split(';').any(|entry| {
        let expanded = expand(entry);
        same(&expanded, dir)
    })
}

#[cfg(any(windows, test))]
fn expand(entry: &str) -> String {
    let mut out = String::new();
    let mut rest = entry;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) => out.push_str(&value),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(windows)]
pub(super) fn offer() -> Option<PathBuf> {
    if hidden() {
        return None;
    }
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    if !dir.join("ochre.exe").is_file() {
        return None;
    }
    let process = std::env::var("PATH").unwrap_or_default();
    if listed(&process, &dir) {
        return None;
    }
    if ochre_os::user_path().is_some_and(|user| listed(&user, &dir)) {
        return None;
    }
    Some(dir)
}

#[cfg(windows)]
pub(super) fn add(dir: &Path) -> Result<(), String> {
    let current = ochre_os::user_path().unwrap_or_default();
    let entry = dir.to_string_lossy().into_owned();
    let next = if current.trim().is_empty() {
        entry
    } else {
        format!("{};{entry}", current.trim_end_matches(';'))
    };
    ochre_os::set_user_path(&next)
}

#[cfg(target_os = "linux")]
pub(super) use linux::{add, offer};

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn offer() -> Option<PathBuf> {
    let _ = hidden();
    None
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn add(_dir: &Path) -> Result<(), String> {
    Err("not supported on this system".to_owned())
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Path, PathBuf};
    use ochre_os::clean_env;

    const NAME: &str = "ochre";

    /// The command line program: the AppImage, or `ochre` beside the window's program.
    fn program() -> Option<PathBuf> {
        let exe = clean_env::stable_exe().ok()?;
        if clean_env::is_image() {
            // One that has to be told how to start needs more than a link.
            return clean_env::stable_exe_vars().is_empty().then_some(exe);
        }
        let cli = exe.with_file_name(NAME);
        cli.is_file().then_some(cli)
    }

    pub(in crate::native) fn offer() -> Option<PathBuf> {
        if super::hidden() {
            return None;
        }
        program()?;
        let bin = PathBuf::from(std::env::var_os("HOME")?).join(".local/bin");
        let path = std::env::var_os("PATH").unwrap_or_default();
        wanted(&path, bin)
    }

    /// `bin`, when no folder of `path` and not `bin` has the program.
    pub(super) fn wanted(path: &std::ffi::OsStr, bin: PathBuf) -> Option<PathBuf> {
        let there = std::env::split_paths(path)
            .chain([bin.clone()])
            .any(|dir| dir.is_absolute() && dir.join(NAME).exists());
        (!there).then_some(bin)
    }

    pub(in crate::native) fn add(dir: &Path) -> Result<(), String> {
        let program = program().ok_or("the ochre program was not found")?;
        link(dir, &program).map_err(|e| e.to_string())
    }

    pub(super) fn link(dir: &Path, program: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let link = dir.join(NAME);
        // What an Ochre that was moved left behind; anything that works is somebody's.
        if link.is_symlink() && !link.exists() {
            std::fs::remove_file(&link)?;
        }
        std::os::unix::fs::symlink(program, link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_entry_matches_ignoring_case_quotes_and_a_trailing_slash() {
        let dir = Path::new(r"C:\Apps\Ochre");
        assert!(listed(r"C:\Windows;c:\apps\ochre\;C:\x", dir));
        assert!(listed(r#""C:\Apps\Ochre""#, dir));
        assert!(!listed(r"C:\Windows;C:\Apps\Other", dir));
        assert!(!listed("", dir));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn the_link_replaces_only_a_broken_one() {
        let dir = ochre_testdir::tempdir().expect("dir");
        let bin = dir.path().join("bin");
        let program = dir.path().join("program");
        std::fs::write(&program, "").expect("program");
        let none = std::ffi::OsStr::new("");
        assert_eq!(linux::wanted(none, bin.clone()), Some(bin.clone()));
        std::fs::create_dir_all(&bin).expect("bin");
        std::os::unix::fs::symlink("/nowhere/ochre", bin.join("ochre")).expect("broken");
        linux::link(&bin, &program).expect("link");
        assert_eq!(
            std::fs::read_link(bin.join("ochre")).expect("link"),
            program
        );
        assert_eq!(linux::wanted(none, bin.clone()), None);
        assert_eq!(linux::wanted(bin.as_os_str(), dir.path().join("x")), None);
        assert!(linux::link(&bin, &program).is_err());
    }
}
