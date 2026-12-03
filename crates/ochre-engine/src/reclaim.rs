//! T3's in-app database reclaim (`persistence/DatabaseStorage.ts` and the exit-time repair in
//! `DatabaseMaintenance.runRequestedReclaim`). Settings writes a request marker; the next
//! start, before the database opens, compacts it once and leaves a failure marker if that fails.
//!
//! Not ported: the copyable `doctor` command for machines that cannot restart themselves
//! (Ochre can always do it at its next start), and the automatic restart (Ochre has no
//! supervisor; the person quits and reopens it).

use crate::Ochre;
use crate::doctor::{self, DATABASE_COMPACTION_RECOMMENDED_BYTES, DoctorError, Status};
use crate::host_resources;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn request_path(home: &Path) -> PathBuf {
    home.join("reclaim-requested")
}

fn failure_path(home: &Path) -> PathBuf {
    home.join("reclaim-failed")
}

fn dismissed_path(home: &Path) -> PathBuf {
    home.join("reclaim-notice-dismissed")
}

/// What Settings shows about the database's freed space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseStorage {
    pub status: Status,
    /// Why the last repair started from Settings failed.
    pub failure: Option<String>,
    /// A request is waiting for the next start.
    pub requested: bool,
    pub dismissed: bool,
}

impl DatabaseStorage {
    /// Offered only on a database without automatic shrinking that holds at least 1 GiB of
    /// freed pages.
    pub fn recommended(&self) -> bool {
        should_recommend(&self.status)
    }

    /// Offline minutes the repair takes, at 30 s per GiB of live data.
    pub fn minutes(&self) -> u64 {
        reclaim_minutes(&self.status)
    }
}

pub fn should_recommend(status: &Status) -> bool {
    !status.incremental_vacuum_enabled
        && status.reclaimable_bytes >= DATABASE_COMPACTION_RECOMMENDED_BYTES
}

pub fn reclaim_minutes(status: &Status) -> u64 {
    let live = status
        .database_bytes
        .saturating_sub(status.reclaimable_bytes);
    live.div_ceil(2 * 1024 * 1024 * 1024).max(1)
}

pub fn storage(home: &Path) -> Result<DatabaseStorage, DoctorError> {
    Ok(DatabaseStorage {
        status: doctor::inspect(&doctor::database_path(home))?,
        failure: std::fs::read_to_string(failure_path(home)).ok(),
        requested: request_path(home).exists(),
        dismissed: dismissed_path(home).exists(),
    })
}

fn format_gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

/// SQLite's search order for its temporary files (`unixTempFileDir` in os_unix.c).
fn sqlite_temp_directory() -> PathBuf {
    if cfg!(windows) {
        return std::env::temp_dir();
    }
    let from_env = |name| std::env::var(name).ok();
    let candidates = [
        from_env("SQLITE_TMPDIR"),
        from_env("TMPDIR"),
        Some("/var/tmp".to_owned()),
        Some("/usr/tmp".to_owned()),
        Some("/tmp".to_owned()),
    ];
    candidates
        .into_iter()
        .flatten()
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .find(|d| std::fs::metadata(d).is_ok_and(|m| m.is_dir() && !m.permissions().readonly()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// VACUUM copies the live pages to a temporary file, then writes them again to the WAL.
/// Returns the (needed, free) bytes when either volume has less than the repair needs.
fn space_shortfall(
    live_bytes: u64,
    database_free: u64,
    temp_free: u64,
    same_volume: bool,
) -> Option<(u64, u64)> {
    let copy = live_bytes.saturating_add(live_bytes.div_ceil(10));
    if same_volume {
        let needed = copy.saturating_mul(2);
        return (database_free < needed).then_some((needed, database_free));
    }
    if database_free < copy {
        return Some((copy, database_free));
    }
    (temp_free < copy).then_some((copy, temp_free))
}

fn space_error(shortfall: (u64, u64)) -> String {
    format!(
        "Reclaiming needs {} of free disk space on this machine. {} is free.",
        format_gib(shortfall.0),
        format_gib(shortfall.1)
    )
}

const PREPARE_FAILED: &str = "Could not prepare the repair. Try again.";

fn judge_free_space<M: PartialEq>(
    live: u64,
    database: Option<(M, u64)>,
    temp: Option<(M, u64)>,
) -> Result<(), String> {
    let (Some((database_mount, database_free)), Some((temp_mount, temp_free))) = (database, temp)
    else {
        return Err(PREPARE_FAILED.to_owned());
    };
    match space_shortfall(live, database_free, temp_free, database_mount == temp_mount) {
        Some(shortfall) => Err(space_error(shortfall)),
        None => Ok(()),
    }
}

fn check_free_space(home: &Path, status: &Status) -> Result<(), String> {
    let live = status
        .database_bytes
        .saturating_sub(status.reclaimable_bytes);
    judge_free_space(
        live,
        host_resources::volume_free_space(home),
        host_resources::volume_free_space(&sqlite_temp_directory()),
    )
}

/// Asks the next start to reclaim the space. A stale dialog can ask after a repair already ran.
pub fn request(home: &Path) -> Result<(), String> {
    let status = doctor::inspect(&doctor::database_path(home)).map_err(|e| e.to_string())?;
    if status.incremental_vacuum_enabled {
        return Err("This database already shrinks on its own. Nothing to reclaim.".to_owned());
    }
    check_free_space(home, &status)?;
    let _ = std::fs::remove_file(failure_path(home));
    std::fs::write(request_path(home), now_ms().to_string()).map_err(|_| PREPARE_FAILED.to_owned())
}

pub fn cancel(home: &Path) {
    let _ = std::fs::remove_file(request_path(home));
}

pub fn dismiss(home: &Path) {
    let _ = std::fs::write(dismissed_path(home), "");
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

/// Runs a repair Settings requested. The caller holds the owner lock and has not opened the
/// database yet.
pub fn run_requested(home: &Path) {
    run_requested_with(home, 10, Duration::from_secs(1));
}

fn run_requested_with(home: &Path, retries: u32, wait: Duration) {
    if !request_path(home).exists() {
        return;
    }
    // One attempt per request, so a repair killed midway (it rolls back) cannot delay later starts.
    let _ = std::fs::remove_file(request_path(home));
    tracing::info!("Reclaiming database space before opening. This can take minutes.");
    let database = doctor::database_path(home);
    let mut attempt = 0;
    let result = loop {
        match doctor::compact(&database, |_| {}) {
            // Agent processes can hold the file for a moment after the last owner stopped.
            Err(DoctorError::InUse { .. }) if attempt < retries => {
                attempt += 1;
                std::thread::sleep(wait);
            }
            other => break other,
        }
    };
    match result {
        Ok(done) => {
            let _ = std::fs::remove_file(failure_path(home));
            let _ = std::fs::remove_file(dismissed_path(home));
            tracing::info!(
                before = done.before_bytes,
                after = done.after_bytes,
                "Reclaimed database space"
            );
        }
        Err(error) => {
            let reason = match error {
                DoctorError::InUse { .. } => "Another program kept the database open. Close other Ochre apps and ochre commands on this machine, then try again.".to_owned(),
                other => other.to_string(),
            };
            tracing::warn!(%reason, "Database space reclamation failed");
            let _ = std::fs::write(failure_path(home), reason);
        }
    }
}

impl Ochre {
    pub fn database_storage(&self) -> Result<DatabaseStorage, String> {
        storage(&self.config().home).map_err(|e| e.to_string())
    }

    /// Settings' Reclaim: the next start compacts the database.
    pub fn request_database_reclaim(&self) -> Result<(), String> {
        request(&self.config().home)
    }

    pub fn cancel_database_reclaim(&self) {
        cancel(&self.config().home);
    }

    pub fn dismiss_database_notice(&self) {
        dismiss(&self.config().home);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn status(db: u64, free: u64, incremental: bool) -> Status {
        Status {
            database_bytes: db,
            reclaimable_bytes: free,
            incremental_vacuum_enabled: incremental,
        }
    }

    fn home_with_free_pages() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let conn = Connection::open(doctor::database_path(home.path())).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB);",
        )
        .unwrap();
        for i in 0..100 {
            conn.execute("INSERT INTO t VALUES (?1, zeroblob(20000))", [i])
                .unwrap();
        }
        conn.execute("DELETE FROM t WHERE id >= 5", []).unwrap();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        home
    }

    #[test]
    fn the_notice_threshold_and_minutes() {
        assert!(should_recommend(&status(2 * GIB, GIB, false)));
        assert!(!should_recommend(&status(2 * GIB, GIB - 1, false)));
        assert!(!should_recommend(&status(2 * GIB, GIB, true)));
        assert_eq!(reclaim_minutes(&status(GIB, 0, false)), 1);
        assert_eq!(reclaim_minutes(&status(10 * GIB, 3 * GIB, false)), 4);
    }

    #[test]
    fn free_space_is_needed_on_each_volume_the_repair_writes_to() {
        // Live data of 10 GiB: the copy is 11 GiB.
        let live = 10 * GIB;
        let copy = 11 * GIB;
        assert_eq!(
            space_shortfall(live, 21 * GIB, 0, true),
            Some((2 * copy, 21 * GIB)),
            "one volume holds the copy and the rewrite"
        );
        assert_eq!(space_shortfall(live, 22 * GIB, 0, true), None);
        assert_eq!(
            space_shortfall(live, copy - 1, 100 * GIB, false),
            Some((copy, copy - 1))
        );
        assert_eq!(
            space_shortfall(live, 100 * GIB, copy - 1, false),
            Some((copy, copy - 1))
        );
        assert_eq!(space_shortfall(live, copy, copy, false), None);
    }

    #[test]
    fn an_unreadable_free_space_reads_as_could_not_prepare_the_repair() {
        assert_eq!(
            judge_free_space::<u8>(GIB, None, Some((1, 100 * GIB))),
            Err("Could not prepare the repair. Try again.".to_owned())
        );
        assert_eq!(
            judge_free_space::<u8>(GIB, Some((1, 100 * GIB)), None),
            Err("Could not prepare the repair. Try again.".to_owned())
        );
        assert_eq!(
            judge_free_space(GIB, Some((1, 100 * GIB)), Some((1, 100 * GIB))),
            Ok(())
        );
    }

    #[test]
    fn the_shortfall_reads_as_t3_words_it() {
        assert_eq!(
            space_error((22 * GIB, 3 * GIB + GIB / 2)),
            "Reclaiming needs 22.0 GiB of free disk space on this machine. 3.5 GiB is free."
        );
    }

    #[test]
    fn a_request_compacts_once_at_the_next_start_and_clears_its_markers() {
        let home = home_with_free_pages();
        let path = home.path();
        dismiss(path);
        assert!(storage(path).unwrap().dismissed);
        std::fs::write(failure_path(path), "old failure").unwrap();
        request(path).unwrap();
        let waiting = storage(path).unwrap();
        assert!(waiting.requested);
        assert_eq!(
            waiting.failure, None,
            "a new request clears the last failure"
        );
        let before = waiting.status.database_bytes;
        run_requested_with(path, 0, Duration::ZERO);
        let after = storage(path).unwrap();
        assert!(!after.requested);
        assert_eq!(after.failure, None);
        assert!(!after.dismissed);
        assert!(after.status.incremental_vacuum_enabled);
        assert!(after.status.database_bytes < before / 4);
        assert_eq!(
            request(path).unwrap_err(),
            "This database already shrinks on its own. Nothing to reclaim."
        );
    }

    #[test]
    fn a_failed_repair_leaves_the_failure_for_settings_and_is_not_retried() {
        let home = home_with_free_pages();
        let path = home.path();
        request(path).unwrap();
        let open = Connection::open(doctor::database_path(path)).unwrap();
        open.query_row("SELECT count(*) FROM t", [], |_| Ok(()))
            .unwrap();
        run_requested_with(path, 1, Duration::from_millis(10));
        let state = storage(path).unwrap();
        assert!(!state.requested, "one attempt per request");
        assert_eq!(
            state.failure.as_deref(),
            Some(
                "Another program kept the database open. Close other Ochre apps and ochre commands on this machine, then try again."
            )
        );
        assert!(!state.status.incremental_vacuum_enabled);
        drop(open);
        request(path).unwrap();
        assert_eq!(storage(path).unwrap().failure, None);
        cancel(path);
        assert!(!storage(path).unwrap().requested);
        run_requested_with(path, 0, Duration::ZERO);
        assert!(
            !storage(path).unwrap().status.incremental_vacuum_enabled,
            "a cancelled request repairs nothing"
        );
    }
}
