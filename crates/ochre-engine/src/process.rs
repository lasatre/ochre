//! Ties provider and terminal processes to the engine owner's lifetime.
//!
//! On Windows a job object does it. Linux has none, and what it has instead is not enough: a
//! parent-death signal follows the thread that started the child, not the process, and does not
//! reach grandchildren. So there [`Tie::tie`] marks a child in its environment, which everything
//! below it inherits, and a small `sh` script (`process_watch.sh`) that waits on a pipe from the
//! owner ends what carries the mark once the owner is gone. It is a script of the system's shell
//! because Ochre's own files may be gone by then (an AppImage unmounts with it).

/// The owner's job object, kept open for the process lifetime (the OS closes it at exit). The
/// process monitor lists its members to find the owner's descendants without opening any other
/// process.
#[cfg(windows)]
static JOB: std::sync::OnceLock<win32job::Job> = std::sync::OnceLock::new();

/// Makes sure that `claude`, `opencode` and the like cannot outlive a crashed or killed owner.
/// Call once, early, in the owner process. On Windows this process joins a job object that kills
/// every process in it when the last handle closes; on Linux it starts the watching script.
/// Elsewhere a no-op: children get EOF on stdin and exit, and terminals get SIGHUP.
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
    #[cfg(target_os = "linux")]
    linux::contain();
}

/// The pids of every process in the owner's job: this process and everything it started that did
/// not break away. `None` when they cannot be told (no job object, or neither Windows nor Linux).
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
    #[cfg(target_os = "linux")]
    {
        Some(linux::contained())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// A command whose process belongs to this owner: it ends with it, and can be ended with
/// everything it started. Not for programs opened for the user, such as an editor.
pub trait Tie {
    fn tie(&mut self) -> &mut Self;
}

impl Tie for std::process::Command {
    fn tie(&mut self) -> &mut Self {
        // A group of its own: Ctrl+C in a terminal that started Ochre is not for the agents.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(self, 0);
        #[cfg(target_os = "linux")]
        if let Some(watch) = linux::WATCH.get() {
            self.env(linux::MARK, &watch.id);
        }
        self
    }
}

impl Tie for tokio::process::Command {
    fn tie(&mut self) -> &mut Self {
        self.as_std_mut().tie();
        self
    }
}

/// Ends a process and everything it started, at once. `pid` must be a child that was not waited
/// for yet, so that the number is still its own.
pub fn kill_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(target_os = "linux")]
    linux::kill_tree(pid);
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = pid;
}

/// Asks a child to end (SIGTERM). The same rule for `pid` as for [`kill_tree`].
#[cfg(unix)]
pub fn ask_to_end(pid: u32) {
    if let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
    }
}

/// Ends a child and waits until it is gone. On Linux everything below it ends too: it is asked
/// first, so that an agent saves what it has, and killed after [`END_GRACE`].
pub async fn end(child: &mut tokio::process::Child) {
    #[cfg(target_os = "linux")]
    if let Some(pid) = child.id() {
        let tree = linux::Tree::of(pid);
        tree.signal(linux::Signal::TERM);
        let _ = tokio::time::timeout(END_GRACE, child.wait()).await;
        tree.kill_rest();
    }
    let _ = child.kill().await;
}

/// How long [`end`] lets a process leave by itself.
pub const END_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Ends a child's whole tree when dropped, unless the child ended before. `kill_on_drop` ends
/// only the child itself, and then nothing tells any more what it had started, so this goes
/// before the `Child` in a struct. On Windows it does nothing: there the job object ends the rest
/// with Ochre.
#[derive(Debug)]
pub struct TreeGuard {
    #[cfg(target_os = "linux")]
    root: Option<ochre_terminal::procs::Proc>,
}

impl TreeGuard {
    pub fn new(child: &tokio::process::Child) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = child;
        Self {
            #[cfg(target_os = "linux")]
            root: child.id().and_then(ochre_terminal::procs::read),
        }
    }

    /// Ends the tree now.
    pub fn kill(&self) {
        #[cfg(target_os = "linux")]
        if let Some(root) = self
            .root
            .as_ref()
            .filter(|p| ochre_terminal::procs::runs(p))
        {
            linux::kill_tree(root.pid);
        }
    }
}

impl Drop for TreeGuard {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use ochre_terminal::procs::{self, Proc};
    use std::collections::HashSet;
    use std::process::{ChildStdin, Command, Stdio};
    use std::sync::OnceLock;

    pub use ochre_terminal::procs::Signal;

    /// The variable that names the owner a process belongs to.
    pub const MARK: &str = "OCHRE_OWNER";
    const SCRIPT: &str = include_str!("process_watch.sh");

    pub struct Watch {
        pub id: String,
        pid: u32,
        /// Closed by the system when this process ends. Rust opens pipes close-on-exec, so no
        /// child holds it open.
        _alive: ChildStdin,
    }

    pub static WATCH: OnceLock<Watch> = OnceLock::new();

    pub fn contain() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| match start() {
            Ok(watch) => {
                let _ = WATCH.set(watch);
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not start the process watcher; children may outlive Ochre");
            }
        });
    }

    fn start() -> std::io::Result<Watch> {
        use std::os::unix::process::CommandExt as _;
        let id = uuid::Uuid::new_v4().to_string();
        let mut child = Command::new("/bin/sh")
            .args(["-c", SCRIPT, "ochre-process-watch", &format!("{MARK}={id}")])
            // Neither a mark of an Ochre this one runs in, nor a folder it would keep in use.
            .env_clear()
            .env(
                "PATH",
                "/usr/bin:/bin:/usr/local/bin:/run/current-system/sw/bin",
            )
            .current_dir("/")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let alive = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("no pipe"))?;
        Ok(Watch {
            id,
            pid: child.id(),
            _alive: alive,
        })
    }

    /// This process, what descends from it, and marked processes whose parent is gone.
    pub fn contained() -> Vec<u32> {
        let table = procs::all();
        let own = std::process::id();
        let mut found = HashSet::from([own]);
        procs::with_descendants(&table, &mut found);
        if let Some(watch) = WATCH.get() {
            let mark = format!("{MARK}={}", watch.id);
            for p in &table {
                // Only this user's processes let their environment be read.
                if !found.contains(&p.pid)
                    && std::fs::read(format!("/proc/{}/environ", p.pid)).is_ok_and(|env| {
                        env.split(|b| *b == 0).any(|entry| entry == mark.as_bytes())
                    })
                {
                    found.insert(p.pid);
                }
            }
            procs::with_descendants(&table, &mut found);
            found.remove(&watch.pid);
        }
        found.into_iter().collect()
    }

    /// A process and what it had started when this was read.
    pub struct Tree(Vec<Proc>);

    impl Tree {
        pub fn of(root: u32) -> Self {
            Self(procs::tree(root))
        }

        pub fn signal(&self, signal: Signal) {
            for p in &self.0 {
                procs::signal(p, signal);
            }
        }

        /// Kills what is left of it, and what it started since. New processes are in one of the
        /// tree's process groups, or below one that still runs.
        pub fn kill_rest(&self) {
            let own = procs::read(std::process::id()).map(|p| p.pgid);
            // A group whose leader was in the tree keeps its number while it has a member.
            let groups: HashSet<u32> = self
                .0
                .iter()
                .filter(|p| p.pgid == p.pid && Some(p.pgid) != own)
                .map(|p| p.pgid)
                .collect();
            for _ in 0..5 {
                let table = procs::all();
                let mut found: HashSet<u32> = table
                    .iter()
                    .filter(|p| {
                        self.0.iter().any(|q| q.pid == p.pid && q.start == p.start)
                            || (groups.contains(&p.pgid) && self.is_group(p.pgid, p))
                    })
                    .map(|p| p.pid)
                    .collect();
                procs::with_descendants(&table, &mut found);
                let left: Vec<&Proc> = table
                    .iter()
                    .filter(|p| found.contains(&p.pid) && !p.zombie)
                    .collect();
                if left.is_empty() {
                    return;
                }
                for p in left {
                    procs::signal(p, Signal::KILL);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }

        /// Whether a member of group `pgid` is of the group this tree had: the number may have
        /// gone to a newer process once the group was empty, and that one leads it itself.
        fn is_group(&self, pgid: u32, member: &Proc) -> bool {
            let Some(leader) = self.0.iter().find(|p| p.pid == pgid) else {
                return false;
            };
            procs::read(pgid).is_none_or(|now| now.start == leader.start)
                && member.start >= leader.start
        }
    }

    pub fn kill_tree(root: u32) {
        Tree::of(root).kill_rest();
    }
}
