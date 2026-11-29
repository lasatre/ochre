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
    base.unwrap_or_else(|| PathBuf::from(".")).join("ochre")
}
