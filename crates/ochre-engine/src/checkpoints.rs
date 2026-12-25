//! Turn checkpoints on top of `ochre-git` (ADR-014). A folder that is not a git repository
//! simply has no checkpoints.

use ochre_core::{CheckpointPhase, CheckpointRef, ThreadId, TurnId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::Instant;

fn ref_name(thread: &ThreadId, turn: &TurnId, phase: CheckpointPhase) -> String {
    let phase = match phase {
        CheckpointPhase::Before => "before",
        CheckpointPhase::After => "after",
    };
    ochre_git::checkpoint_ref(thread.as_str(), &format!("{turn}-{phase}"))
}

/// How long a message waits for the snapshot from before its turn (T3's `BASELINE_CAPTURE_BUDGET`).
/// After that the turn starts without one, and its files cannot be brought back.
const BEFORE_LIMIT: Duration = Duration::from_secs(5);

/// The wait for the snapshots before a session's turns.
#[derive(Debug)]
pub struct Before {
    limit: Duration,
    /// The turn that started without a snapshot because it took too long.
    late: Mutex<Option<TurnId>>,
}

impl Default for Before {
    fn default() -> Self {
        Self::within(BEFORE_LIMIT)
    }
}

impl Before {
    pub fn within(limit: Duration) -> Self {
        Self {
            limit,
            late: Mutex::default(),
        }
    }

    fn deadline(&self) -> Instant {
        Instant::now() + self.limit
    }

    fn late(&self) -> std::sync::MutexGuard<'_, Option<TurnId>> {
        self.late.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Snapshots the folders before `turn`, all within the limit.
    pub async fn capture(
        &self,
        folders: &[PathBuf],
        thread: &ThreadId,
        turn: &TurnId,
    ) -> Vec<Option<CheckpointRef>> {
        let deadline = self.deadline();
        let mut taken = Vec::new();
        for folder in folders {
            let (given_up, run) = start(folder, ref_name(thread, turn, CheckpointPhase::Before));
            let done = tokio::time::timeout_at(deadline, run).await;
            taken.push(done.unwrap_or_else(|_| {
                given_up.store(true, Ordering::SeqCst);
                tracing::warn!(workspace = %folder.display(), "a turn starts without its checkpoint, which takes too long");
                *self.late() = Some(turn.clone());
                Ok(None)
            }));
        }
        taken.into_iter().map(|c| c.ok().flatten()).collect()
    }

    /// Whether `turn` started without a snapshot because it took too long. Says so once.
    pub fn was_late(&self, turn: &TurnId) -> bool {
        self.late().take_if(|late| late == turn).is_some()
    }
}

/// Snapshots the workspace after a turn; `None` when it is not a repository or git fails (logged).
pub async fn capture_after(cwd: &Path, thread: &ThreadId, turn: &TurnId) -> Option<CheckpointRef> {
    let (_, run) = start(cwd, ref_name(thread, turn, CheckpointPhase::After));
    run.await.ok().flatten()
}

/// One snapshot of a folder at a time: the second then finds the first one's index.
fn folder_lock(folder: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    locks.entry(folder.to_path_buf()).or_default().clone()
}

fn start(cwd: &Path, name: String) -> (Arc<AtomicBool>, JoinHandle<Option<CheckpointRef>>) {
    let given_up = Arc::new(AtomicBool::new(false));
    let (cwd, stop) = (cwd.to_path_buf(), given_up.clone());
    let lock = folder_lock(&cwd);
    let run = tokio::task::spawn_blocking(move || {
        let _one = lock.lock().unwrap_or_else(|e| e.into_inner());
        if stop.load(Ordering::SeqCst) || !ochre_git::is_repo(&cwd) {
            return None;
        }
        match ochre_git::capture_unless(&cwd, &name, &stop) {
            Ok(taken) => taken.map(|c| CheckpointRef {
                ref_name: c.ref_name,
                commit: c.commit,
                tree: c.tree,
            }),
            Err(e) => {
                tracing::warn!(error = %e, workspace = %cwd.display(), "checkpoint capture failed");
                None
            }
        }
    });
    (given_up, run)
}

pub fn to_git(c: &CheckpointRef) -> ochre_git::Checkpoint {
    ochre_git::Checkpoint {
        ref_name: c.ref_name.clone(),
        commit: c.commit.clone(),
        tree: c.tree.clone(),
    }
}

pub async fn delete(root: String, thread: ThreadId) {
    let root = PathBuf::from(root);
    let _ = tokio::task::spawn_blocking(move || {
        if ochre_git::is_repo(&root)
            && let Err(e) =
                ochre_git::delete_refs(&root, &format!("refs/ochre/checkpoints/{thread}/"))
        {
            tracing::warn!(error = %e, "deleting checkpoint refs failed");
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A repository whose file takes `seconds` to read the first time.
    fn slow_repo(seconds: u32) -> ochre_testdir::TempDir {
        let dir = ochre_testdir::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]);
        git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "init"]);
        let clean = format!("sleep {seconds}; cat");
        git(dir.path(), &["config", "filter.slow.clean", &clean]);
        std::fs::write(dir.path().join(".gitattributes"), "*.big filter=slow\n").unwrap();
        std::fs::write(dir.path().join("a.big"), "big\n").unwrap();
        dir
    }

    #[tokio::test]
    async fn a_turn_does_not_wait_for_a_slow_snapshot_and_the_next_one_is_fast() {
        let dir = slow_repo(6);
        let folders = [dir.path().to_path_buf()];
        let thread = ThreadId::from("t");
        let (one, two) = (TurnId::from("one"), TurnId::from("two"));
        let before = Before::within(Duration::from_millis(500));
        let asked = Instant::now();
        assert_eq!(before.capture(&folders, &thread, &one).await, [None]);
        assert!(asked.elapsed() < Duration::from_secs(4), "it waited");
        assert!(!before.was_late(&two));
        assert!(before.was_late(&one));
        assert!(!before.was_late(&one), "said once");

        // Waits for the files to be read, and does not read them a second time.
        let after = capture_after(dir.path(), &thread, &one).await.unwrap();
        let read = asked.elapsed();
        assert!(read < Duration::from_secs(11), "read twice: {read:?}");
        let patient = Before::within(Duration::from_secs(60));
        let next = patient.capture(&folders, &thread, &two).await;
        assert_eq!(next[0].as_ref().unwrap().tree, after.tree);
        assert!(!patient.was_late(&two));
        // What was given up left no checkpoint.
        let refs = git(dir.path(), &["for-each-ref", "--format=%(refname)"]);
        assert!(!refs.contains("one-before"), "{refs}");
        assert!(refs.contains("one-after") && refs.contains("two-before"));
    }

    #[tokio::test]
    async fn a_folder_without_a_repository_is_not_late() {
        let dir = ochre_testdir::tempdir().unwrap();
        let before = Before::default();
        let turn = TurnId::from("one");
        let folders = [dir.path().to_path_buf()];
        let taken = before.capture(&folders, &ThreadId::from("t"), &turn).await;
        assert_eq!(taken, [None]);
        assert!(!before.was_late(&turn));
    }
}
