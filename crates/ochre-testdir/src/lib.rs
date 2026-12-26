//! Temporary folders for tests. A `tempfile::TempDir` in a `#[tokio::test]` is dropped at the end
//! of the test's body, while the runtime still runs the engine's tasks: they hold the database
//! open and their agents run in the folder, Windows refuses to delete it, and `TempDir` says
//! nothing. A folder from here is removed when the test's thread ends instead. By then the
//! runtime is gone, and with it the tasks, the database and (`kill_on_drop`) the agents.
//!
//! An engine in a test is a real one: asked to open a file in an editor, it would do so on the
//! computer the tests run on. Making a folder or keeping a runtime here bars that for the process.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A killed process and a detached thread let go of their files a moment after the runtime ends.
const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Parked {
    runtimes: Vec<tokio::runtime::Runtime>,
    dirs: Vec<tempfile::TempDir>,
}

thread_local! {
    static PARKED: RefCell<Parked> = RefCell::default();
}

impl Drop for Parked {
    fn drop(&mut self) {
        for runtime in self.runtimes.drain(..) {
            runtime.shutdown_timeout(PATIENCE);
        }
        let deadline = Instant::now() + PATIENCE;
        for dir in self.dirs.drain(..) {
            let path = dir.keep();
            while let Err(error) = std::fs::remove_dir_all(&path) {
                if !path.exists() {
                    break;
                }
                if Instant::now() > deadline {
                    eprintln!("a test left {} behind: {error}", path.display());
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Writes a Git hook, or any script something is to run: Git skips a hook that is not executable.
pub fn write_script(path: impl AsRef<Path>, text: &str) -> std::io::Result<()> {
    let path = path.as_ref();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let draft = path.with_extension("draft");
        std::fs::write(&draft, text)?;
        std::fs::set_permissions(&draft, std::fs::Permissions::from_mode(0o755))?;
        copy_program(&draft, path)?;
        std::fs::remove_file(&draft)
    }
    #[cfg(not(unix))]
    std::fs::write(path, text)
}

/// Copies a program that is to be started. On Unix another process does it: a program cannot be
/// started while it is open for writing, and one that another test starts at that moment would
/// inherit this process's open file for an instant ("Text file busy").
pub fn copy_program(from: impl AsRef<Path>, to: impl AsRef<Path>) -> std::io::Result<()> {
    let (from, to) = (from.as_ref(), to.as_ref());
    #[cfg(unix)]
    {
        let status = std::process::Command::new("cp")
            .arg("-p")
            .args([from, to])
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(format!("cp ended with {status}")))
        }
    }
    #[cfg(not(unix))]
    std::fs::copy(from, to).map(|_| ())
}

/// A new empty folder that lives until the calling test's thread ends.
#[derive(Clone, Debug)]
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

/// [`tempfile::tempdir`], kept until the calling test's thread ends.
pub fn tempdir() -> std::io::Result<TempDir> {
    labelled(".tmp")
}

/// [`tempdir`] whose folder name starts with `prefix`.
pub fn labelled(prefix: &str) -> std::io::Result<TempDir> {
    ochre_os::editors::bar();
    let dir = tempfile::Builder::new().prefix(prefix).tempdir()?;
    let path = dir.path().to_owned();
    PARKED.with(|parked| parked.borrow_mut().dirs.push(dir));
    Ok(TempDir(path))
}

/// Keeps a runtime a test made itself until the test's thread ends, and stops it before the
/// folders go.
pub fn keep(runtime: tokio::runtime::Runtime) -> tokio::runtime::Handle {
    ochre_os::editors::bar();
    let handle = runtime.handle().clone();
    PARKED.with(|parked| parked.borrow_mut().runtimes.push(runtime));
    handle
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use super::*;

    #[test]
    fn a_test_with_a_folder_opens_nothing() {
        let dir = tempdir().unwrap();
        let refused = ochre_os::editors::reveal(&dir.path().join("none"));
        assert!(matches!(
            refused,
            Err(ochre_os::editors::EditorError::InTest(_))
        ));
    }

    #[test]
    fn a_folder_goes_with_its_thread_after_the_tasks_that_hold_files_in_it() {
        let path = std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let path = runtime.block_on(async {
                let dir = tempdir().unwrap();
                let file = std::fs::File::create(dir.path().join("held")).unwrap();
                tokio::spawn(async move {
                    let _held = file;
                    std::future::pending::<()>().await;
                });
                tokio::task::yield_now().await;
                dir.path().to_owned()
            });
            assert!(path.join("held").exists());
            keep(runtime);
            path
        })
        .join()
        .unwrap();
        assert!(!path.exists());
    }
}
