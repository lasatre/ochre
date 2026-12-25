//! Where the files that pages download are kept.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The person's download folder, as their desktop names it.
pub fn folder(home: Option<&OsStr>, config: Option<&OsStr>) -> Option<PathBuf> {
    let home = PathBuf::from(home.filter(|h| !h.is_empty())?);
    let config = config
        .filter(|c| !c.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from);
    let named = std::fs::read_to_string(config.join("user-dirs.dirs"))
        .ok()
        .and_then(|dirs| {
            let line = dirs
                .lines()
                .find_map(|l| l.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?;
            let path = line.trim().trim_matches('"');
            match path.strip_prefix("$HOME") {
                Some(rest) => Some(home.join(rest.trim_start_matches('/'))),
                None => path.starts_with('/').then(|| PathBuf::from(path)),
            }
        });
    Some(named.unwrap_or_else(|| home.join("Downloads")))
}

/// A path in `folder` for a file a page named, with a number when the name is taken.
pub fn free(folder: &Path, name: &str, taken: &dyn Fn(&Path) -> bool) -> PathBuf {
    let name: String = name
        .chars()
        .map(|c| if c == '/' || c.is_control() { '_' } else { c })
        .collect();
    let name = match name.trim_start_matches('.') {
        "" => "download",
        name => name,
    };
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => (stem, format!(".{ending}")),
        _ => (name, String::new()),
    };
    (0..)
        .map(|n| match n {
            0 => folder.join(name),
            n => folder.join(format!("{stem} ({n}){ending}")),
        })
        .find(|path| !taken(path))
        .unwrap_or_else(|| folder.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktops_own_folder_is_used() {
        let dir = tempfile::tempdir().expect("dir");
        let home = Some(dir.path().as_os_str());
        assert_eq!(folder(home, None), Some(dir.path().join("Downloads")));
        assert_eq!(folder(None, None), None);
        std::fs::create_dir(dir.path().join(".config")).expect("dir");
        let dirs = dir.path().join(".config/user-dirs.dirs");
        std::fs::write(&dirs, "# x\nXDG_DOWNLOAD_DIR=\"$HOME/Geladen\"\n").expect("write");
        assert_eq!(folder(home, None), Some(dir.path().join("Geladen")));
        std::fs::write(&dirs, "XDG_DOWNLOAD_DIR=\"/data/in\"\n").expect("write");
        assert_eq!(folder(home, None), Some("/data/in".into()));
    }

    #[test]
    fn a_name_stays_in_the_folder_and_replaces_nothing() {
        let here = Path::new("/d");
        let none = |_: &Path| false;
        assert_eq!(
            free(here, "../../etc/passwd", &none),
            Path::new("/d/_.._etc_passwd")
        );
        assert_eq!(free(here, "..", &none), Path::new("/d/download"));
        let taken = |p: &Path| p.ends_with("a.tar.gz") || p.ends_with("a.tar (1).gz");
        assert_eq!(free(here, "a.tar.gz", &taken), Path::new("/d/a.tar (2).gz"));
    }
}
