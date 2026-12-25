use std::path::PathBuf;

/// Ochre's data directory: `OCHRE_HOME`, else the platform data dir + `ochre` (ADR-004). On Linux
/// that is `$XDG_DATA_HOME/ochre`, by default `~/.local/share/ochre`. Never `~/.t3`.
///
/// It stays what it was at the first call: the login shell's environment, read later, may set
/// another `XDG_DATA_HOME`.
pub fn home() -> PathBuf {
    static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    HOME.get_or_init(find_home).clone()
}

fn find_home() -> PathBuf {
    if let Some(h) = std::env::var_os("OCHRE_HOME") {
        return PathBuf::from(h);
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        // The XDG rules say to ignore an empty or relative one.
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    };
    let base = base.unwrap_or_else(|| PathBuf::from("."));
    let home = base.join("ochre");
    // Ochre was called Hermit until 2026-11-29; keep an existing Hermit data dir.
    let legacy = base.join("hermit");
    if !home.exists() && legacy.join("hermit.sqlite").exists() {
        let _ = std::fs::rename(&legacy, &home);
    }
    home
}

/// The user's home folder as the environment names it. WSL can hand Linux programs Windows' own
/// `USERPROFILE`, which is not their home.
pub fn user_home() -> Option<std::ffi::OsString> {
    let windows = std::env::var_os("USERPROFILE").filter(|_| cfg!(windows));
    windows.or_else(|| std::env::var_os("HOME"))
}

/// Renames a data dir's pre-rename database (`hermit.sqlite` and its WAL files) to the current
/// name, once.
pub fn migrate_legacy_database(home: &std::path::Path) {
    if home.join("ochre.sqlite").exists() || !home.join("hermit.sqlite").exists() {
        return;
    }
    for suffix in ["", "-wal", "-shm"] {
        let from = home.join(format!("hermit.sqlite{suffix}"));
        if from.exists() {
            let _ = std::fs::rename(from, home.join(format!("ochre.sqlite{suffix}")));
        }
    }
}

/// `~` or `~/...` from the user's home folder (T3's `expandHomePath`); other paths as given.
pub fn expand_home(path: &str) -> std::path::PathBuf {
    let home = || crate::paths::user_home().map(std::path::PathBuf::from);
    match path.strip_prefix('~') {
        Some("") => home().unwrap_or_else(|| path.into()),
        Some(rest) if rest.starts_with(['/', '\\']) => home()
            .map(|h| h.join(&rest[1..]))
            .unwrap_or_else(|| path.into()),
        _ => path.into(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_hermit_database_is_renamed_once() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("hermit.sqlite"), "old").expect("write");
        std::fs::write(dir.path().join("hermit.sqlite-wal"), "wal").expect("write");
        super::migrate_legacy_database(dir.path());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ochre.sqlite")).expect("moved"),
            "old"
        );
        assert!(dir.path().join("ochre.sqlite-wal").exists());
        std::fs::write(dir.path().join("hermit.sqlite"), "stale").expect("write");
        super::migrate_legacy_database(dir.path());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ochre.sqlite")).expect("kept"),
            "old"
        );
    }
}
