//! The environment of the programs Ochre starts, and the path Ochre itself can be found at later.
//!
//! An AppImage runs from a mount (`/tmp/.mount_*`, or a folder it was extracted to) that is gone
//! when it exits, and its start script points library, plugin and program paths into it. A program
//! of the system that inherits those loads the wrong libraries or none. [`adopt`] takes them out
//! of this process first thing in `main`, so whatever starts a program later hands on what the
//! user had. Outside an AppImage, and off Linux, nothing changes.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Set by the AppImage runtime about itself.
const RUNTIME_NAMES: [&str; 4] = ["APPIMAGE", "APPDIR", "ARGV0", "OWD"];
/// Makes the AppImage runtime extract instead of mount, for a system without FUSE.
const EXTRACT_AND_RUN: &str = "APPIMAGE_EXTRACT_AND_RUN";

/// The AppImage this process runs from.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Image {
    file: PathBuf,
    /// It was extracted to a folder, which means mounting did not work or was not wanted.
    extracted: bool,
}

type Vars = Vec<(OsString, OsString)>;

/// What [`adopt`] found, before it changed anything.
#[derive(Debug, Default)]
struct Found {
    image: Option<Image>,
    /// The variables it removed or shortened, as they were.
    before: Vars,
}

static FOUND: OnceLock<Found> = OnceLock::new();

fn found() -> &'static Found {
    FOUND.get_or_init(|| look(&std::env::vars_os().collect::<Vars>()))
}

fn look(vars: &[(OsString, OsString)]) -> Found {
    if !cfg!(target_os = "linux") {
        return Found::default();
    }
    let exe = std::env::current_exe().unwrap_or_default();
    Found {
        image: image(vars, &exe),
        before: changes(vars)
            .into_iter()
            .filter_map(|(name, _)| vars.iter().find(|(n, _)| *n == name).cloned())
            .collect(),
    }
}

fn get<'a>(vars: &'a [(OsString, OsString)], name: &str) -> Option<&'a OsStr> {
    vars.iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_os_str())
        .filter(|v| !v.is_empty())
}

/// The AppImage `exe` runs from. The variables alone do not say so: a terminal that is an
/// AppImage hands its own to everything started in it.
fn image(vars: &[(OsString, OsString)], exe: &Path) -> Option<Image> {
    let file = PathBuf::from(get(vars, "APPIMAGE")?);
    let dir = Path::new(get(vars, "APPDIR")?);
    let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !file.is_absolute() || !(exe.starts_with(dir) || exe.starts_with(real)) {
        return None;
    }
    let extracted = !dir
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with(".mount_"));
    Some(Image { file, extracted })
}

/// What has to change for a foreign program: `None` removes the variable.
fn changes(vars: &[(OsString, OsString)]) -> Vec<(OsString, Option<OsString>)> {
    if get(vars, "APPIMAGE").is_none() && get(vars, "APPDIR").is_none() {
        return Vec::new();
    }
    let dir = get(vars, "APPDIR")
        .map(Path::new)
        .filter(|d| d.is_absolute() && d.components().count() > 1);
    let mut out = Vec::new();
    for (name, value) in vars {
        if RUNTIME_NAMES.iter().any(|n| name == n) {
            out.push((name.clone(), None));
            continue;
        }
        // Ochre's own settings may point at files in the image, and only Ochre reads them.
        if name.to_string_lossy().starts_with("OCHRE_") {
            continue;
        }
        let Some(kept) = dir.and_then(|dir| without(name, value, dir)) else {
            continue;
        };
        out.push((name.clone(), kept));
    }
    out
}

/// The entries of `value` that are not below `dir`: `None` when all of them stay, `Some(None)`
/// when none does.
fn without(name: &OsStr, value: &OsStr, dir: &Path) -> Option<Option<OsString>> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        // The loader takes semicolons too.
        let semicolons = name == "LD_LIBRARY_PATH";
        let entries: Vec<&[u8]> = value
            .as_bytes()
            .split(|b| *b == b':' || (semicolons && *b == b';'))
            .collect();
        let kept: Vec<&[u8]> = entries
            .iter()
            .copied()
            .filter(|e| !below(Path::new(OsStr::from_bytes(e)), dir))
            .collect();
        if kept.len() == entries.len() {
            return None;
        }
        // Start scripts write `$APPDIR/lib:$NAME`, which leaves an empty entry when the variable
        // was unset. For the loader and the shell that means the current folder.
        if kept.iter().all(|e| e.is_empty()) {
            return Some(None);
        }
        Some(Some(OsString::from_vec(kept.join(&b':'))))
    }
    #[cfg(not(unix))]
    {
        let _ = (name, value, dir);
        None
    }
}

/// Where `..` leads depends on links, so an entry with one stays.
#[cfg(unix)]
fn below(entry: &Path, dir: &Path) -> bool {
    entry.starts_with(dir)
        && !entry
            .components()
            .any(|c| c == std::path::Component::ParentDir)
}

/// Takes the AppImage's variables out of this process, and remembers them. Call it first in
/// `main`, before any thread starts.
pub fn adopt() {
    let vars: Vars = std::env::vars_os().collect();
    if FOUND.set(look(&vars)).is_err() || !cfg!(target_os = "linux") {
        return;
    }
    for (name, value) in changes(&vars) {
        // SAFETY: `main` calls this before it starts a thread, so nothing else reads or writes
        // the environment meanwhile.
        unsafe {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
}

/// This process's environment as a program of the system should get it.
pub fn vars() -> Vec<(OsString, OsString)> {
    let mut vars: Vars = std::env::vars_os().collect();
    if cfg!(target_os = "linux") {
        for (name, value) in changes(&vars) {
            vars.retain(|(n, _)| *n != name);
            vars.extend(value.map(|value| (name, value)));
        }
    }
    vars
}

/// Gives `command` that environment, for a process that did not call [`adopt`]. Call it before
/// setting variables of your own (`tokio`'s command: `clean_env::apply(command.as_std_mut())`).
pub fn apply(command: &mut std::process::Command) {
    if !cfg!(target_os = "linux") {
        return;
    }
    for (name, value) in changes(&std::env::vars_os().collect::<Vars>()) {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
}

/// What [`adopt`] took out or shortened, as it was: for starting a program that lies in the image.
pub fn image_vars() -> &'static [(OsString, OsString)] {
    &found().before
}

/// The path that still starts this Ochre after it has exited, for whatever stores one: the
/// AppImage's file and not its mount, otherwise the executable.
pub fn stable_exe() -> std::io::Result<PathBuf> {
    if let Some(image) = &found().image {
        return Ok(image.file.clone());
    }
    let exe = std::env::current_exe()?;
    Ok(if cfg!(target_os = "linux") {
        replaced(exe)
    } else {
        exe
    })
}

/// Linux calls the program of a process ` (deleted)` once an update put another file there.
fn replaced(exe: PathBuf) -> PathBuf {
    if exe.exists() {
        return exe;
    }
    match exe.to_string_lossy().strip_suffix(" (deleted)") {
        Some(now) if Path::new(now).exists() => PathBuf::from(now),
        _ => exe,
    }
}

/// Whether [`stable_exe`] is an AppImage, which is one program for the window and the CLI.
pub fn is_image() -> bool {
    found().image.is_some()
}

/// Variables [`stable_exe`] needs to start: an AppImage that was extracted because it could not
/// be mounted has to be told so again.
pub fn stable_exe_vars() -> Vec<(&'static str, &'static str)> {
    match &found().image {
        Some(image) if image.extracted => vec![(EXTRACT_AND_RUN, "1")],
        _ => Vec::new(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    const MOUNT: &str = "/tmp/.mount_OchreAbc";

    fn vars(list: &[(&str, &str)]) -> Vars {
        list.iter().map(|(n, v)| (n.into(), v.into())).collect()
    }

    fn in_image(list: &[(&str, &str)]) -> Vars {
        let mut all = vars(&[
            ("APPIMAGE", "/home/me/Ochre.AppImage"),
            ("APPDIR", MOUNT),
            ("OWD", "/home/me"),
            ("ARGV0", "Ochre.AppImage"),
        ]);
        all.extend(vars(list));
        all
    }

    fn after(vars: &Vars, name: &str) -> Option<String> {
        let changed = changes(vars).into_iter().find(|(n, _)| n == name);
        match changed {
            Some((_, value)) => value.map(|v| v.to_string_lossy().into_owned()),
            None => get(vars, name).map(|v| v.to_string_lossy().into_owned()),
        }
    }

    #[test]
    fn only_entries_of_the_image_go() {
        let vars = in_image(&[
            ("PATH", "/tmp/.mount_OchreAbc/usr/bin:/usr/bin:/home/me/bin"),
            (
                "LD_LIBRARY_PATH",
                "/tmp/.mount_OchreAbc/usr/lib;/opt/cuda/lib",
            ),
            ("GTK_PATH", "/tmp/.mount_OchreAbc/usr/lib/gtk-3.0"),
            ("QT_PLUGIN_PATH", "/tmp/.mount_OchreAbc/plugins:"),
            ("XDG_DATA_DIRS", "/tmp/.mount_OchreAbcd/share:/usr/share"),
            ("ODD", "/tmp/.mount_OchreAbc/../x"),
            ("HOME", "/home/me"),
            ("OCHRE_WEB_DIR", "/tmp/.mount_OchreAbc/web"),
        ]);
        assert_eq!(
            after(&vars, "PATH").as_deref(),
            Some("/usr/bin:/home/me/bin")
        );
        assert_eq!(
            after(&vars, "LD_LIBRARY_PATH").as_deref(),
            Some("/opt/cuda/lib")
        );
        for gone in [
            "GTK_PATH",
            "QT_PLUGIN_PATH",
            "APPIMAGE",
            "APPDIR",
            "OWD",
            "ARGV0",
        ] {
            assert_eq!(after(&vars, gone), None, "{gone}");
        }
        let changed: Vec<_> = changes(&vars).into_iter().map(|(n, _)| n).collect();
        for kept in ["XDG_DATA_DIRS", "ODD", "HOME", "OCHRE_WEB_DIR"] {
            assert!(!changed.iter().any(|n| n == kept), "{kept}");
        }
    }

    #[test]
    fn without_an_image_nothing_changes() {
        assert!(changes(&vars(&[("PATH", "/usr/bin"), ("OWD", "/x")])).is_empty());
        // A root folder as `APPDIR` would take every path.
        let odd = vars(&[("APPDIR", "/"), ("PATH", "/usr/bin")]);
        assert_eq!(after(&odd, "PATH").as_deref(), Some("/usr/bin"));
    }

    #[test]
    fn the_image_is_ours_only_when_the_program_lies_in_it() {
        let vars = in_image(&[]);
        let exe = Path::new("/tmp/.mount_OchreAbc/usr/bin/ochre");
        assert_eq!(
            image(&vars, exe),
            Some(Image {
                file: "/home/me/Ochre.AppImage".into(),
                extracted: false
            })
        );
        // Started from a terminal that is an AppImage.
        assert_eq!(image(&vars, Path::new("/usr/bin/ochre")), None);
        let mut extracted = vars.clone();
        extracted[1].1 = "/tmp/appimage_extracted_1".into();
        let exe = Path::new("/tmp/appimage_extracted_1/usr/bin/ochre");
        assert!(image(&extracted, exe).is_some_and(|i| i.extracted));
    }

    #[test]
    fn an_updated_program_is_found_under_its_own_name() {
        let dir = tempfile::tempdir().expect("dir");
        let exe = dir.path().join("ochre");
        std::fs::write(&exe, "new").expect("file");
        let old = PathBuf::from(format!("{} (deleted)", exe.display()));
        assert_eq!(replaced(old), exe);
        let gone = PathBuf::from("/no/ochre (deleted)");
        assert_eq!(replaced(gone.clone()), gone);
    }
}
