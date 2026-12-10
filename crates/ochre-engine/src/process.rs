//! Ties provider and terminal processes to the engine owner's lifetime.

/// The owner's job object, kept open for the process lifetime (the OS closes it at exit). The
/// process monitor lists its members to find the owner's descendants without opening any other
/// process.
#[cfg(windows)]
static JOB: std::sync::OnceLock<win32job::Job> = std::sync::OnceLock::new();

/// On Windows, puts this process in a job object that kills every process in it when the last
/// handle closes, so `claude.exe`, `opencode` and terminal shells cannot outlive a crashed or
/// killed owner. Call once, early, in the owner process. Elsewhere a no-op: children get EOF on
/// stdin and exit, and terminals get SIGHUP.
pub fn contain_child_processes() {
    #[cfg(windows)]
    {
        let mut limits = win32job::ExtendedLimitInfo::new();
        // Breakaway is allowed so an editor Ochre opens can outlive it; children do not ask for it.
        limits.limit_kill_on_job_close().limit_breakaway_ok();
        match win32job::Job::create_with_limit_info(&limits) {
            Ok(job) => match job.assign_current_process() {
                Ok(()) => {
                    let _ = JOB.set(job);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "could not join a job object; children may outlive Ochre")
                }
            },
            Err(e) => tracing::warn!(error = %e, "could not create a job object"),
        }
    }
}

/// The pids of every process in the owner's job: this process and everything it started that did
/// not break away. `None` when there is no job (not Windows, or it could not be set up).
pub fn contained_pids() -> Option<Vec<u32>> {
    #[cfg(windows)]
    {
        let ids = JOB.get()?.query_process_id_list().ok()?;
        Some(
            ids.into_iter()
                .filter_map(|id| u32::try_from(id).ok())
                .collect(),
        )
    }
    #[cfg(not(windows))]
    {
        None
    }
}
