//! The parts a page adds to the bare [`StubPlatform`](crate::StubPlatform): files of its own that
//! live in memory and are written behind it, and what only the browser can do.

use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use crate::notify_ui::{Activation, SystemToast};
use crate::platform::{Cue, DirEntryInfo};
use ochre_core::marker::{MaybeSend, MaybeSync};

/// What the browser does for the app beyond drawing it.
pub trait Browser: MaybeSend + MaybeSync {
    fn sound(&self, cue: Cue);
    fn toast(&self, toast: SystemToast, activate: Activation);
    fn badge(&self, count: usize);
    fn allow_toasts(&self);
    /// Loads the page again, with the host's present build.
    fn reload(&self);
    /// Ends this browser's session on the host and forgets what it kept here.
    fn sign_out(&self);
    /// The browser says it has no network at all.
    fn has_no_network(&self) -> bool;
    /// Whether a page may draw with WebGL here.
    fn has_webgl(&self) -> bool;
    /// The tab's icon, as a `data:` address.
    fn icon(&self, data: &str);
    /// The color of what the browser paints around the page, `#rrggbb`.
    fn theme_color(&self, color: &str);
}

#[cfg(not(target_arch = "wasm32"))]
type Changed = Box<dyn Fn() + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type Changed = Box<dyn Fn()>;

/// Files in memory: a page's drafts and layouts. IndexedDB cannot be read while painting, so all
/// of them are loaded before the first frame, and `changed` tells whoever writes them out.
pub struct MemoryFiles {
    files: Mutex<BTreeMap<PathBuf, Vec<u8>>>,
    changed: Changed,
}

fn missing() -> Error {
    Error::from(ErrorKind::NotFound)
}

impl MemoryFiles {
    pub fn new(
        files: impl IntoIterator<Item = (PathBuf, Vec<u8>)>,
        changed: impl Fn() + MaybeSend + MaybeSync + 'static,
    ) -> Self {
        Self {
            files: Mutex::new(files.into_iter().collect()),
            changed: Box::new(changed),
        }
    }

    fn files(&self) -> MutexGuard<'_, BTreeMap<PathBuf, Vec<u8>>> {
        self.files.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Every file, to write out.
    pub fn all(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let files = self.files();
        files.iter().map(|(p, b)| (p.clone(), b.clone())).collect()
    }

    pub(crate) fn read(&self, path: &Path) -> Result<Vec<u8>> {
        self.files().get(path).cloned().ok_or_else(missing)
    }

    pub(crate) fn write(&self, path: &Path, bytes: &[u8]) {
        let before = self.files().insert(path.to_owned(), bytes.to_vec());
        if before.as_deref() != Some(bytes) {
            (self.changed)();
        }
    }

    pub(crate) fn append(&self, path: &Path, bytes: &[u8]) {
        let mut all = self.read(path).unwrap_or_default();
        all.extend_from_slice(bytes);
        self.write(path, &all);
    }

    pub(crate) fn remove(&self, path: &Path) -> Result<()> {
        self.files().remove(path).ok_or_else(missing)?;
        (self.changed)();
        Ok(())
    }

    pub(crate) fn len(&self, path: &Path) -> Option<u64> {
        self.files().get(path).map(|b| b.len() as u64)
    }

    /// A folder is there when a file is in it.
    pub(crate) fn is_dir(&self, path: &Path) -> bool {
        self.files()
            .keys()
            .any(|file| file != path && file.starts_with(path))
    }

    pub(crate) fn list(&self, path: &Path) -> Vec<DirEntryInfo> {
        let files = self.files();
        let mut found = BTreeMap::new();
        for file in files.keys() {
            let Ok(rest) = file.strip_prefix(path) else {
                continue;
            };
            let mut parts = rest.components();
            if let Some(first) = parts.next() {
                let name = first.as_os_str().to_string_lossy().into_owned();
                found.insert(name, parts.next().is_some());
            }
        }
        found
            .into_iter()
            .map(|(name, is_dir)| DirEntryInfo {
                path: path.join(&name),
                name,
                is_dir,
            })
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::platform::{Platform, StubPlatform};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_pages_files_are_read_back_and_every_change_is_told() {
        let changes = Arc::new(AtomicUsize::new(0));
        let told = changes.clone();
        let kept = [(PathBuf::from("/page/drafts.json"), b"{}".to_vec())];
        let files = Arc::new(MemoryFiles::new(kept, move || {
            told.fetch_add(1, Ordering::Relaxed);
        }));
        let platform = StubPlatform::new(PathBuf::from("/page"), |_| {}).with_files(files.clone());
        let drafts = Path::new("/page/drafts.json");
        assert_eq!(platform.read(drafts).unwrap(), b"{}");
        platform.write_atomic(drafts, b"{\"a\":1}").unwrap();
        platform.write(drafts, b"{\"a\":1}").unwrap();
        assert_eq!(
            changes.load(Ordering::Relaxed),
            1,
            "the same bytes are no change"
        );
        platform
            .append(Path::new("/page/logs/one.txt"), b"line\n")
            .unwrap();
        assert!(platform.is_dir(Path::new("/page/logs")) && platform.is_file(drafts));
        let listed = platform.list_dir(Path::new("/page")).unwrap();
        let names: Vec<_> = listed.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        assert_eq!(names, [("drafts.json", false), ("logs", true)]);
        platform.remove_file(drafts).unwrap();
        assert!(!platform.exists(drafts) && platform.read(drafts).is_err());
        assert_eq!(files.all().len(), 1);
    }
}
