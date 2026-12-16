//! Scratch homes and runtimes for unit tests: unique, and gone when the test's thread ends.
//! The runtime goes first, so the engine it ran lets go of its database before the folder is
//! removed.

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Default)]
struct Scratch {
    runtimes: Vec<tokio::runtime::Runtime>,
    dirs: Vec<tempfile::TempDir>,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for runtime in self.runtimes.drain(..) {
            runtime.shutdown_timeout(Duration::from_secs(5));
        }
    }
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

/// Removes the folders earlier runs could not (a database file may still be open when its test
/// ends on Windows).
fn sweep_old() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > Duration::from_secs(600)));
            if name.starts_with("ochre-") && name.contains("-test-") && old {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    });
}

/// A new empty directory that lives as long as the calling test thread.
pub(crate) fn new(label: &str) -> PathBuf {
    sweep_old();
    let dir = tempfile::Builder::new()
        .prefix(&format!("ochre-{label}-test-"))
        .tempdir()
        .expect("scratch home");
    let path = dir.path().to_owned();
    SCRATCH.with(|s| s.borrow_mut().dirs.push(dir));
    path
}

/// Keeps `runtime` until the test's thread ends and hands out its handle.
pub(crate) fn keep(runtime: tokio::runtime::Runtime) -> tokio::runtime::Handle {
    let handle = runtime.handle().clone();
    SCRATCH.with(|s| s.borrow_mut().runtimes.push(runtime));
    handle
}
