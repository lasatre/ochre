//! Which Chromium runs the pages: one the person named, one the system has, or the one Ochre
//! downloaded.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The names a Chromium goes by on `PATH`, in the order they are tried.
const NAMES: [&str; 11] = [
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
    "microsoft-edge",
    "microsoft-edge-stable",
    "brave",
    "brave-browser",
    "vivaldi",
    "vivaldi-stable",
    "chrome-headless-shell",
];

/// The browser to run: `named` (`OCHRE_CHROMIUM_BIN`) or nothing else when it is set, then the
/// names on `path`, then a downloaded one under `downloads`.
pub fn browser(named: Option<&OsStr>, path: Option<&OsStr>, downloads: &Path) -> Option<PathBuf> {
    if let Some(named) = named.filter(|n| !n.is_empty()) {
        let named = PathBuf::from(named);
        return runs(&named).then_some(named);
    }
    let dirs: Vec<PathBuf> = path
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    NAMES
        .iter()
        .flat_map(|name| dirs.iter().map(move |dir| dir.join(name)))
        .find(|file| runs(file) && !is_snap(file))
        .or_else(|| super::install::installed(downloads))
}

/// Whether a `chrome-headless-shell`, which is headless without being told.
pub fn is_shell(file: &Path) -> bool {
    file.file_name()
        .is_some_and(|n| n.to_string_lossy().contains("headless-shell"))
}

fn runs(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A snap may not read or write hidden folders, where Ochre keeps its profiles. Ubuntu's
/// `chromium-browser` is a script that starts the snap.
fn is_snap(file: &Path) -> bool {
    let real = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_owned());
    if real.starts_with("/snap") || real.file_name().is_some_and(|n| n == "snap") {
        return true;
    }
    let mut head = [0u8; 4096];
    let read = std::fs::File::open(&real)
        .and_then(|mut f| std::io::Read::read(&mut f, &mut head))
        .unwrap_or(0);
    let head = &head[..read];
    head.starts_with(b"#!") && head.windows(10).any(|w| w == b"/snap/bin/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn program(dir: &Path, name: &str, body: &str, mode: u32) -> PathBuf {
        let file = dir.join(name);
        std::fs::write(&file, body).expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).expect("mode");
        file
    }

    #[test]
    fn the_named_browser_wins_and_a_wrong_name_is_not_replaced_by_another() {
        let dir = tempfile::tempdir().expect("dir");
        let system = program(dir.path(), "chromium", "", 0o755);
        let named = program(dir.path(), "mine", "", 0o755);
        let path = Some(dir.path().as_os_str());
        let none = dir.path().join("none");
        assert_eq!(browser(Some(named.as_os_str()), path, &none), Some(named));
        assert_eq!(browser(None, path, &none), Some(system.clone()));
        assert_eq!(browser(Some(OsStr::new("")), path, &none), Some(system));
        assert_eq!(browser(Some(OsStr::new("/no/such")), path, &none), None);
    }

    #[test]
    fn what_cannot_run_or_is_a_snap_is_passed_over() {
        let dir = tempfile::tempdir().expect("dir");
        let none = dir.path().join("none");
        program(dir.path(), "chromium", "", 0o644);
        program(
            dir.path(),
            "chromium-browser",
            "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n",
            0o755,
        );
        let path = Some(dir.path().as_os_str());
        assert_eq!(browser(None, path, &none), None);
        let edge = program(dir.path(), "microsoft-edge", "#!/bin/sh\n", 0o755);
        assert_eq!(browser(None, path, &none), Some(edge));
        assert_eq!(browser(None, None, &none), None);
    }
}
