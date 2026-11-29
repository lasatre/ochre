use std::path::PathBuf;

/// Ochre's data directory: `OCHRE_HOME`, else the platform data dir + `ochre` (ADR-004).
/// Never `~/.t3`.
pub fn home() -> PathBuf {
    if let Some(h) = std::env::var_os("OCHRE_HOME") {
        return PathBuf::from(h);
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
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
