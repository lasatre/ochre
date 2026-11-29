//! Ties provider and terminal processes to the engine owner's lifetime.

/// On Windows, puts this process in a job object that kills every process in it when the last
/// handle closes, so `claude.exe`, `opencode` and terminal shells cannot outlive a crashed or
/// killed owner. Call once, early, in the owner process. Elsewhere a no-op: children get EOF on
/// stdin and exit, and terminals get SIGHUP.
pub fn contain_child_processes() {
    #[cfg(windows)]
    {
        let mut limits = win32job::ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close();
        match win32job::Job::create_with_limit_info(&limits) {
            Ok(job) => match job.assign_current_process() {
                // The job must stay open for the process lifetime; the OS closes it at exit.
                Ok(()) => std::mem::forget(job),
                Err(e) => {
                    tracing::warn!(error = %e, "could not join a job object; children may outlive Hermit")
                }
            },
            Err(e) => tracing::warn!(error = %e, "could not create a job object"),
        }
    }
}
