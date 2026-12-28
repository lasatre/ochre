//! A program of ours with everything it starts, so that all of it can be ended.

/// Ending the program alone would leave what it started, such as the `ssh` to a jump host.
pub struct Family {
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
    #[cfg(unix)]
    leader: u32,
}

impl Family {
    /// `pid` is a child that was started with [`crate::detach`] just now and not waited for yet,
    /// so that the number is its own.
    pub fn of(pid: u32) -> Self {
        Self {
            #[cfg(windows)]
            job: job_with(pid).ok(),
            #[cfg(unix)]
            leader: pid,
        }
    }

    /// Ends all of them at once. The child still must not have been waited for.
    pub fn end(&self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::System::JobObjects::TerminateJobObject;
            // SAFETY: the handle is ours and open.
            let _ = unsafe { TerminateJobObject(HANDLE(job.as_raw_handle()), 1) };
        }
        #[cfg(unix)]
        if let Ok(leader) = i32::try_from(self.leader)
            && leader > 1
        {
            // SAFETY: `kill` takes no memory. `detach` made the child the leader of its group.
            unsafe { libc::kill(-leader, libc::SIGKILL) };
        }
    }
}

/// A job object with the process in it. What is left in it ends when the handle is closed.
#[cfg(windows)]
fn job_with(pid: u32) -> windows::core::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: plain calls; both handles are new and get one owner each, and `limits` outlives the
    // call that reads it.
    unsafe {
        let job = CreateJobObjectW(None, windows::core::PCWSTR::null())?;
        let owned = OwnedHandle::from_raw_handle(job.0);
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        )?;
        let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid)?;
        let _process = OwnedHandle::from_raw_handle(process.0);
        AssignProcessToJobObject(job, process)?;
        Ok(owned)
    }
}
