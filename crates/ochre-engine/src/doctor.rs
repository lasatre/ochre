//! `ochre doctor`: inspect the data directory's database and reclaim its unused space
//! (T3's `apps/server/src/cli/doctor.ts` and `persistence/DatabaseMaintenance.ts`).
//!
//! Not ported: the pre-0.1.0 database repair (Ochre has no legacy database), the background
//! service pause (Ochre has none), "Removing superseded events" (the event log trims itself to a
//! window on every commit) and "Rebuilding the search index" (thread search keeps no index).

use rusqlite::{Connection, OpenFlags};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// A reclaim is recommended at this much unused space even when automatic shrinking is on.
pub const DATABASE_COMPACTION_RECOMMENDED_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum DoctorError {
    #[error("No existing Ochre database was found in this data directory.")]
    Missing,
    #[error("{}", in_use_message(*.pid))]
    InUse { pid: Option<u32> },
    #[error("Could not write the output: {0}")]
    Output(#[from] std::io::Error),
    #[error("Could not read the database. Check that this user can open it.")]
    Inspect(#[source] rusqlite::Error),
    #[error(
        "Database compaction failed. Check that no other process has the database open and enough disk space is available."
    )]
    Compact(#[source] rusqlite::Error),
}

fn in_use_message(pid: Option<u32>) -> String {
    match pid {
        Some(pid) => format!("Stop Ochre process {pid} before repairing the database."),
        None => "Stop Ochre before repairing the database.".to_owned(),
    }
}

pub fn database_path(home: &Path) -> PathBuf {
    home.join("ochre.sqlite")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub database_bytes: u64,
    pub reclaimable_bytes: u64,
    pub incremental_vacuum_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairId {
    Database,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repair {
    pub id: RepairId,
    pub title: &'static str,
    pub description: String,
    pub recommended: bool,
}

/// Picks the unit after rounding, so a size just under 1 GiB reads "1.00 GiB", not "1024.0 MiB".
/// Rounds half up on exact integers, as JavaScript's `toFixed` does on these exact values.
pub fn format_bytes(bytes: u64) -> String {
    let bytes = u128::from(bytes);
    let tenths_mib = (bytes * 10 + (1 << 19)) >> 20;
    let kib = bytes.div_ceil(1024);
    if tenths_mib >= 10240 {
        let hundredths = (bytes * 100 + (1 << 29)) >> 30;
        format!("{}.{:02} GiB", hundredths / 100, hundredths % 100)
    } else if kib >= 1024 {
        format!("{}.{} MiB", tenths_mib / 10, tenths_mib % 10)
    } else {
        format!("{kib} KiB")
    }
}

pub fn format_elapsed(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub fn inspect(database: &Path) -> Result<Status, DoctorError> {
    if !database.exists() {
        return Err(DoctorError::Missing);
    }
    let read = || -> rusqlite::Result<Status> {
        let conn = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let pragma =
            |name: &str| conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0));
        let page_size = pragma("page_size")?.max(0) as u64;
        Ok(Status {
            database_bytes: pragma("page_count")?.max(0) as u64 * page_size,
            reclaimable_bytes: pragma("freelist_count")?.max(0) as u64 * page_size,
            incremental_vacuum_enabled: pragma("auto_vacuum")? == 2,
        })
    };
    read().map_err(DoctorError::Inspect)
}

pub fn repairs(status: &Status) -> Vec<Repair> {
    if status.incremental_vacuum_enabled && status.reclaimable_bytes == 0 {
        return Vec::new();
    }
    let lead = if status.incremental_vacuum_enabled {
        "Returns unused space to disk."
    } else {
        "Returns unused space to disk and turns on automatic shrinking."
    };
    vec![Repair {
        id: RepairId::Database,
        title: "Reclaim database space",
        description: format!(
            "{lead}\n  Rewrites the whole {} database, which can take more than an hour on a large database or slow disk.\n  May need temporary disk space while it runs.",
            format_bytes(status.database_bytes)
        ),
        recommended: !status.incremental_vacuum_enabled
            || status.reclaimable_bytes >= DATABASE_COMPACTION_RECOMMENDED_BYTES,
    }]
}

/// Takes the owner lock so no Ochre starts mid-repair. Held while the returned file lives.
pub fn lock_home(home: &Path) -> Result<File, DoctorError> {
    let in_use = |pid| DoctorError::InUse { pid };
    let lock = File::create(home.join("owner.lock")).map_err(|_| in_use(None))?;
    if lock.try_lock().is_ok() {
        return Ok(lock);
    }
    let pid = std::fs::read(home.join("endpoint.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|v| v["pid"].as_u64())
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| process_alive(*pid));
    Err(in_use(pid))
}

fn process_alive(pid: u32) -> bool {
    let pid = sysinfo::Pid::from_u32(pid);
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[pid]),
        true,
        sysinfo::ProcessRefreshKind::nothing(),
    );
    system.process(pid).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactStep {
    Vacuum,
    Checkpoint,
}

impl CompactStep {
    pub fn label(self) -> &'static str {
        match self {
            Self::Vacuum => "Rewriting the database file",
            Self::Checkpoint => "Flushing the write-ahead log",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Compacted {
    pub before_bytes: u64,
    pub after_bytes: u64,
}

/// VACUUMs into incremental auto_vacuum. Refuses while another connection has the database
/// open, even an idle one: in WAL mode the exclusive lock is refused then.
pub fn compact(
    database: &Path,
    mut on_step: impl FnMut(CompactStep),
) -> Result<Compacted, DoctorError> {
    if !database.exists() {
        return Err(DoctorError::Missing);
    }
    // The size the inspect line reports (pages, WAL included), not the main file's: T3 stats the
    // file, so its "before" disagrees with its first line while the WAL holds unwritten pages.
    let pages = |conn: &Connection| {
        let pragma =
            |name: &str| conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0));
        Ok::<u64, rusqlite::Error>(
            pragma("page_count")?.max(0) as u64 * pragma("page_size")?.max(0) as u64,
        )
    };
    let mut before_bytes = 0;
    let mut after_bytes = 0;
    let mut run = || -> Result<(), DoctorError> {
        let conn = Connection::open(database).map_err(DoctorError::Compact)?;
        conn.busy_timeout(std::time::Duration::ZERO)
            .map_err(DoctorError::Compact)?;
        conn.execute_batch("PRAGMA main.locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;")
            .map_err(|e| match e.sqlite_error_code() {
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                    DoctorError::InUse { pid: None }
                }
                _ => DoctorError::Compact(e),
            })?;
        before_bytes = pages(&conn).map_err(DoctorError::Compact)?;
        on_step(CompactStep::Vacuum);
        // VACUUM is required to enable incremental auto_vacuum on an existing database.
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;")
            .map_err(DoctorError::Compact)?;
        on_step(CompactStep::Checkpoint);
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .map_err(DoctorError::Compact)?;
        after_bytes = pages(&conn).map_err(DoctorError::Compact)?;
        Ok(())
    };
    run()?;
    Ok(Compacted {
        before_bytes,
        after_bytes,
    })
}

pub struct Options {
    pub fix: bool,
    pub dry_run: bool,
    pub interactive: bool,
}

/// What the command does. `choose` shows the repairs to a person and returns the ids they
/// picked; `None` means they quit.
pub fn run(
    home: &Path,
    options: &Options,
    out: &mut dyn Write,
    choose: impl FnOnce(&[Repair]) -> Option<Vec<RepairId>>,
) -> Result<(), DoctorError> {
    let database = database_path(home);
    let status = inspect(&database)?;
    writeln!(
        out,
        "Database: {}, {} reclaimable.",
        format_bytes(status.database_bytes),
        format_bytes(status.reclaimable_bytes)
    )?;
    let repairs = repairs(&status);
    if repairs.is_empty() {
        writeln!(out, "Nothing to repair.")?;
        return Ok(());
    }
    for repair in &repairs {
        let mark = if repair.recommended {
            " (recommended)"
        } else {
            ""
        };
        writeln!(out, "\n{}{mark}\n  {}", repair.title, repair.description)?;
    }
    if options.dry_run {
        writeln!(out, "\nDry run: nothing changed.")?;
        return Ok(());
    }
    if !options.fix && !options.interactive {
        writeln!(
            out,
            "\nRun in a terminal to choose repairs, or pass --fix for the recommended ones."
        )?;
        return Ok(());
    }
    let selected = if options.fix {
        repairs
            .iter()
            .filter(|r| r.recommended)
            .map(|r| r.id)
            .collect()
    } else {
        choose(&repairs).unwrap_or_default()
    };
    if selected.is_empty() {
        let message = if options.fix {
            "No recommended repairs; nothing changed."
        } else {
            "No repairs selected; nothing changed."
        };
        writeln!(out, "{message}")?;
        return Ok(());
    }
    if selected.contains(&RepairId::Database) {
        // Held until the repair ends, so an Ochre launched meanwhile is refused.
        let _lock = lock_home(home)?;
        writeln!(
            out,
            "\nReclaiming database space. Each step is shown as it starts."
        )?;
        let started = Instant::now();
        let result = compact(&database, |step| {
            let _ = writeln!(
                out,
                "  [{}] {}",
                format_elapsed(started.elapsed().as_secs()),
                step.label()
            );
        })?;
        writeln!(
            out,
            "Done in {}: {} -> {}.",
            format_elapsed(started.elapsed().as_secs()),
            format_bytes(result.before_bytes),
            format_bytes(result.after_bytes)
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn status(db: u64, free: u64, incremental: bool) -> Status {
        Status {
            database_bytes: db,
            reclaimable_bytes: free,
            incremental_vacuum_enabled: incremental,
        }
    }

    fn run_text(home: &Path, options: Options) -> Result<String, DoctorError> {
        let mut out = Vec::new();
        run(home, &options, &mut out, |_| None)?;
        Ok(String::from_utf8(out).unwrap())
    }

    /// A database with `rows` thousands of padded rows, then all deleted, so it has free pages.
    fn bloated_home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let conn = Connection::open(database_path(home.path())).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE t (id INTEGER PRIMARY KEY, body TEXT);",
        )
        .unwrap();
        let pad = "x".repeat(2000);
        for i in 0..2000 {
            conn.execute(
                "INSERT INTO t (id, body) VALUES (?1, ?2)",
                rusqlite::params![i, pad],
            )
            .unwrap();
        }
        conn.execute("DELETE FROM t WHERE id >= 10", []).unwrap();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
        home
    }

    #[test]
    fn sizes_pick_the_unit_after_rounding() {
        assert_eq!(format_bytes(0), "0 KiB");
        assert_eq!(format_bytes(1), "1 KiB");
        assert_eq!(format_bytes(1023 * 1024), "1023 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(format_bytes(5 * 1024 * 1024 + 512 * 1024), "5.5 MiB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.00 GiB");
        // 1023.97 MiB rounds to 1024.0 MiB, so it reads in GiB.
        assert_eq!(format_bytes((1023.97 * 1024.0 * 1024.0) as u64), "1.00 GiB");
        assert_eq!(
            format_bytes((1023.94 * 1024.0 * 1024.0) as u64),
            "1023.9 MiB"
        );
        // An exact tie rounds up, as toFixed does: 0.25 MiB of 1.25 -> 1.3.
        assert_eq!(format_bytes(1024 * 1024 + 256 * 1024), "1.3 MiB");
        assert_eq!(format_elapsed(65), "1:05");
        assert_eq!(format_elapsed(3600), "60:00");
    }

    #[test]
    fn repair_list_and_recommendation_rules() {
        let gib = DATABASE_COMPACTION_RECOMMENDED_BYTES;
        assert!(repairs(&status(10 << 20, 0, true)).is_empty());
        let off = repairs(&status(10 << 20, 0, false));
        assert_eq!(off.len(), 1);
        assert!(off[0].recommended);
        assert!(off[0].description.starts_with(
            "Returns unused space to disk and turns on automatic shrinking.\n  Rewrites the whole 10.0 MiB database,"
        ));
        let small = repairs(&status(10 << 20, 1 << 20, true));
        assert!(!small[0].recommended);
        assert!(
            small[0]
                .description
                .starts_with("Returns unused space to disk.\n")
        );
        assert!(repairs(&status(2 * gib, gib, true))[0].recommended);
        assert!(!repairs(&status(2 * gib, gib - 1, true))[0].recommended);
    }

    #[test]
    fn missing_database_is_an_error() {
        let home = tempfile::tempdir().unwrap();
        let err = run_text(
            home.path(),
            Options {
                fix: false,
                dry_run: true,
                interactive: false,
            },
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "No existing Ochre database was found in this data directory."
        );
    }

    #[test]
    fn dry_run_non_interactive_and_nothing_to_repair_output() {
        let home = bloated_home();
        let dry = run_text(
            home.path(),
            Options {
                fix: true,
                dry_run: true,
                interactive: false,
            },
        )
        .unwrap();
        assert!(dry.starts_with("Database: "));
        assert!(dry.contains("\nReclaim database space (recommended)\n  Returns unused space to disk and turns on automatic shrinking.\n"));
        assert!(dry.ends_with("\nDry run: nothing changed.\n"));
        let quiet = run_text(
            home.path(),
            Options {
                fix: false,
                dry_run: false,
                interactive: false,
            },
        )
        .unwrap();
        assert!(quiet.ends_with(
            "\nRun in a terminal to choose repairs, or pass --fix for the recommended ones.\n"
        ));
        let none = run_text(
            home.path(),
            Options {
                fix: false,
                dry_run: false,
                interactive: true,
            },
        )
        .unwrap();
        assert!(none.ends_with("No repairs selected; nothing changed.\n"));

        run_text(
            home.path(),
            Options {
                fix: true,
                dry_run: false,
                interactive: false,
            },
        )
        .unwrap();
        let clean = run_text(
            home.path(),
            Options {
                fix: false,
                dry_run: false,
                interactive: false,
            },
        )
        .unwrap();
        assert!(clean.ends_with("Nothing to repair.\n"), "{clean}");
    }

    #[test]
    fn compaction_shrinks_the_file_and_turns_on_incremental_vacuum() {
        let home = bloated_home();
        let db = database_path(home.path());
        let before = inspect(&db).unwrap();
        assert!(!before.incremental_vacuum_enabled);
        assert!(before.reclaimable_bytes > 1_000_000);
        let mut steps = Vec::new();
        let done = compact(&db, |s| steps.push(s)).unwrap();
        assert_eq!(steps, [CompactStep::Vacuum, CompactStep::Checkpoint]);
        assert_eq!(done.before_bytes, before.database_bytes);
        assert_eq!(done.after_bytes, std::fs::metadata(&db).unwrap().len());
        assert!(done.after_bytes < done.before_bytes / 10);
        let after = inspect(&db).unwrap();
        assert!(after.incremental_vacuum_enabled);
        assert_eq!(after.reclaimable_bytes, 0);
    }

    #[test]
    fn repair_is_refused_while_the_home_is_owned_or_the_database_open() {
        let home = bloated_home();
        let held = File::create(home.path().join("owner.lock")).unwrap();
        held.try_lock().unwrap();
        let err = run_text(
            home.path(),
            Options {
                fix: true,
                dry_run: false,
                interactive: false,
            },
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "Stop Ochre before repairing the database.");
        std::fs::write(
            home.path().join("endpoint.json"),
            format!("{{\"pid\": {}}}", std::process::id()),
        )
        .unwrap();
        let err = run_text(
            home.path(),
            Options {
                fix: true,
                dry_run: false,
                interactive: false,
            },
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "Stop Ochre process {} before repairing the database.",
                std::process::id()
            )
        );
        drop(held);
        let open = Connection::open(database_path(home.path())).unwrap();
        open.query_row("SELECT count(*) FROM t", [], |_| Ok(()))
            .unwrap();
        let err = compact(&database_path(home.path()), |_| {}).unwrap_err();
        assert!(matches!(err, DoctorError::InUse { .. }), "{err}");
    }
}
