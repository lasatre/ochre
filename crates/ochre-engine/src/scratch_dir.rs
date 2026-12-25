//! A private folder under the system's temp folder for one run of an agent's CLI, removed when
//! the run ends however it ends: finished, failed, timed out or cancelled.

use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) struct ScratchDir(PathBuf);

impl ScratchDir {
    /// `<temp>/ochre-<label>-<uuid>`.
    pub(crate) fn new(label: &str) -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("ochre-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir)?;
        // Prompts and answers go through it, and `/tmp` is everyone's.
        crate::secrets::owner_only(&dir, 0o700);
        Ok(Self(dir))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
            return;
        }
        // Windows keeps the files of a CLI that was just killed for a moment; this may run on the
        // runtime's thread, so the waiting happens on another.
        let dir = std::mem::take(&mut self.0);
        std::thread::spawn(move || {
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(200));
                if std::fs::remove_dir_all(&dir).is_ok() {
                    return;
                }
            }
            tracing::warn!(dir = %dir.display(), "could not remove a scratch folder");
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_whose_file_is_still_open_goes_once_it_is_closed() {
        let dir = ScratchDir::new("scratch-test").expect("dir");
        let path = dir.path().to_owned();
        let held = std::fs::File::create(path.join("held")).expect("file");
        drop(dir);
        drop(held);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while path.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!path.exists());
    }
}
