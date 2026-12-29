//! T3's keep-awake (`apps/server/src/background/KeepAwake.ts`): while any agent works, the
//! computer is stopped from going to sleep, and it may sleep again once they finish. A
//! machine that is idle for a while does not sleep between back-to-back turns because the
//! release waits out [`RELEASE_GRACE`].
//!
//! The decision logic is [`KeepAwake`], generic over an [`Inhibitor`] and driven by explicit
//! timestamps, so tests use a fake clock and never hold a real machine awake. [`run`] feeds it
//! from the engine's updates and settings.
//!
//! Windows is asked directly. Elsewhere, and from inside WSL, a process of its own holds the
//! machine awake, as T3's does.

use crate::{Ochre, Update};
use ochre_core::Event;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;

/// Bridges gaps between back-to-back runs, so a long-idle machine does not sleep mid-queue.
pub const RELEASE_GRACE: Duration = Duration::from_secs(60);
const BACKOFF_START: Duration = Duration::from_secs(5);
const BACKOFF_CAP: Duration = Duration::from_secs(600);
/// How often a live inhibitor is checked for having exited.
const POLL: Duration = Duration::from_millis(500);

/// `ES_CONTINUOUS | ES_SYSTEM_REQUIRED` (0x80000001), held by the calling thread until the
/// script ends.
const WINDOWS_HOLD_SCRIPT: &str = r#"$t = Add-Type -Name Power -Namespace Ochre -PassThru -MemberDefinition '[DllImport("kernel32.dll")] public static extern uint SetThreadExecutionState(uint f);'; [void]$t::SetThreadExecutionState([uint32]2147483649); [Console]::Out.WriteLine()"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
    Linux,
    Other,
}

impl Platform {
    pub fn current() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(target_os = "linux") {
            Platform::Linux
        } else {
            Platform::Other
        }
    }
}

/// What to spawn for a hold. The command writes a line to stdout once it holds its inhibitor,
/// holds until it exits, and exits on its own if Ochre dies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InhibitorCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The hold ends when this pipe closes (WSL, where a Linux pid cannot be waited on).
    pub stdin_pipe: bool,
}

pub fn inhibitor_command(platform: Platform, pid: u32, is_wsl: bool) -> Option<InhibitorCommand> {
    // logind inside the WSL VM cannot block Windows sleep.
    if is_wsl {
        return Some(InhibitorCommand {
            program: "powershell.exe".into(),
            args: vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-Command".to_owned(),
                format!("{WINDOWS_HOLD_SCRIPT}; [void][Console]::In.ReadToEnd()"),
            ],
            stdin_pipe: true,
        });
    }
    match platform {
        Platform::MacOs => Some(InhibitorCommand {
            program: "sh".into(),
            args: vec![
                "-c".into(),
                r#"echo && exec caffeinate -i -w "$0""#.into(),
                pid.to_string(),
            ],
            stdin_pipe: false,
        }),
        Platform::Linux => Some(InhibitorCommand {
            program: "systemd-inhibit".into(),
            args: vec![
                "--what=sleep".into(),
                "--who=Ochre".into(),
                "--why=Agents are working".into(),
                "--mode=block".into(),
                // systemd-inhibit starts this only after logind grants the lock.
                "sh".into(),
                "-c".into(),
                r#"echo && exec tail --pid="$0" -f /dev/null"#.into(),
                pid.to_string(),
            ],
            stdin_pipe: false,
        }),
        Platform::Windows | Platform::Other => None,
    }
}

fn running_in_wsl() -> bool {
    // Services started by systemd lack WSL_DISTRO_NAME; the kernel release does not.
    cfg!(target_os = "linux")
        && std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .is_ok_and(|release| release.to_lowercase().contains("microsoft"))
}

/// A running sleep inhibitor, as far as the controller needs to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Poll {
    Running { held: bool },
    Exited { code: i32, stderr: String },
}

pub trait Inhibitor {
    fn engage(&mut self) -> Result<(), String>;
    fn release(&mut self);
    fn poll(&mut self) -> Poll;
    /// Whether a hold can end by itself, so that it has to be looked at.
    fn can_end(&self) -> bool {
        true
    }
}

impl<I: Inhibitor + ?Sized> Inhibitor for Box<I> {
    fn engage(&mut self) -> Result<(), String> {
        (**self).engage()
    }
    fn release(&mut self) {
        (**self).release();
    }
    fn poll(&mut self) -> Poll {
        (**self).poll()
    }
    fn can_end(&self) -> bool {
        (**self).can_end()
    }
}

#[cfg(windows)]
#[derive(Default)]
struct WindowsInhibitor(Option<ochre_os::awake::Awake>);

#[cfg(windows)]
impl Inhibitor for WindowsInhibitor {
    fn engage(&mut self) -> Result<(), String> {
        self.0 = Some(ochre_os::awake::Awake::hold("Agents are working")?);
        Ok(())
    }
    fn release(&mut self) {
        self.0 = None;
    }
    fn poll(&mut self) -> Poll {
        Poll::Running {
            held: self.0.is_some(),
        }
    }
    fn can_end(&self) -> bool {
        false
    }
}

fn inhibitor() -> Option<Box<dyn Inhibitor + Send>> {
    #[cfg(windows)]
    if Platform::current() == Platform::Windows {
        return Some(Box::new(WindowsInhibitor::default()));
    }
    let spec = inhibitor_command(Platform::current(), std::process::id(), running_in_wsl())?;
    Some(Box::new(ProcessInhibitor::new(spec)))
}

/// Exponential from 5 s, capped at 10 min; `failures` counts from 1.
pub fn backoff(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(16);
    (BACKOFF_START * (1u32 << shift)).min(BACKOFF_CAP)
}

/// Holds an inhibitor while wanted and for [`RELEASE_GRACE`] after; a new want inside the grace
/// keeps the same hold. Times are offsets from any fixed origin.
pub struct KeepAwake<I: Inhibitor> {
    inhibitor: I,
    /// The hold is wanted, grace included.
    active: bool,
    release_at: Option<Duration>,
    engaged: bool,
    announced: bool,
    failures: u32,
    retry_at: Option<Duration>,
}

impl<I: Inhibitor> KeepAwake<I> {
    pub fn new(inhibitor: I) -> Self {
        Self {
            inhibitor,
            active: false,
            release_at: None,
            engaged: false,
            announced: false,
            failures: 0,
            retry_at: None,
        }
    }

    /// Tells the controller whether the hold is wanted now (setting on and agents busy).
    pub fn update(&mut self, now: Duration, wanted: bool) {
        if wanted {
            self.release_at = None;
            if !self.active {
                self.active = true;
                self.failures = 0;
                self.retry_at = None;
            }
        } else if self.active && self.release_at.is_none() {
            self.release_at = Some(now + RELEASE_GRACE);
        }
        self.poll(now);
    }

    /// Releases an expired grace, notices an inhibitor that exited, and retries after backoff.
    pub fn poll(&mut self, now: Duration) {
        if self.release_at.is_some_and(|at| now >= at) {
            self.release();
            self.active = false;
            self.release_at = None;
            self.retry_at = None;
            self.failures = 0;
            return;
        }
        if !self.active {
            return;
        }
        if self.engaged {
            match self.inhibitor.poll() {
                Poll::Running { held } => {
                    if held && !self.announced {
                        self.announced = true;
                        tracing::info!("keep-awake holding sleep inhibitor");
                    }
                }
                Poll::Exited { code, stderr } => {
                    let stderr = stderr.trim();
                    if stderr.is_empty() {
                        tracing::warn!("sleep inhibitor exited with code {code}");
                    } else {
                        tracing::warn!("sleep inhibitor exited with code {code}: {stderr}");
                    }
                    self.engaged = false;
                    self.announced = false;
                    self.failed(now);
                }
            }
        }
        if !self.engaged && self.retry_at.is_none_or(|at| now >= at) {
            match self.inhibitor.engage() {
                Ok(()) => {
                    self.engaged = true;
                    self.retry_at = None;
                }
                Err(e) => {
                    tracing::warn!("keep-awake sleep inhibitor stopped: {e}");
                    self.failed(now);
                }
            }
        }
    }

    fn failed(&mut self, now: Duration) {
        self.failures += 1;
        self.retry_at = Some(now + backoff(self.failures));
    }

    fn release(&mut self) {
        if self.engaged {
            self.inhibitor.release();
            if self.announced {
                tracing::info!("keep-awake released sleep inhibitor");
            }
        }
        self.engaged = false;
        self.announced = false;
    }

    /// When [`poll`](Self::poll) next has something to do, if ever.
    pub fn next_wake(&self, now: Duration) -> Option<Duration> {
        let mut at = [self.release_at, self.retry_at.filter(|_| !self.engaged)]
            .into_iter()
            .flatten()
            .min();
        if self.engaged && self.inhibitor.can_end() {
            let poll = now + POLL;
            at = Some(at.map_or(poll, |a| a.min(poll)));
        }
        at
    }

    #[cfg(test)]
    fn is_engaged(&self) -> bool {
        self.engaged
    }
}

#[cfg(target_os = "linux")]
const NO_ASK_PASSWORD: &str = "--no-ask-password";

/// Older versions of `systemd-inhibit` refuse to run with an option they do not know.
#[cfg(target_os = "linux")]
fn knows_no_ask_password(program: &std::path::Path) -> bool {
    program == std::path::Path::new("systemd-inhibit")
        && Command::new(program)
            .arg("--help")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(NO_ASK_PASSWORD))
}

/// The real inhibitor: a child process that holds it until killed.
struct ProcessInhibitor {
    spec: InhibitorCommand,
    child: Option<Running>,
}

struct Running {
    child: Child,
    held: Arc<AtomicBool>,
    stderr: Arc<Mutex<String>>,
    readers: Vec<JoinHandle<()>>,
}

impl ProcessInhibitor {
    fn new(spec: InhibitorCommand) -> Self {
        Self { spec, child: None }
    }

    fn stop(&mut self) {
        if let Some(mut run) = self.child.take() {
            // On Linux the lock's holder is `tail` below `systemd-inhibit`, and would stay.
            #[cfg(target_os = "linux")]
            crate::process::kill_tree(run.child.id());
            let _ = run.child.kill();
            let _ = run.child.wait();
            for reader in run.readers {
                let _ = reader.join();
            }
        }
    }
}

impl Drop for ProcessInhibitor {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Inhibitor for ProcessInhibitor {
    fn engage(&mut self) -> Result<(), String> {
        self.stop();
        let mut cmd = Command::new(&self.spec.program);
        // Without a desktop session logind may want a password, and systemd would ask for it in the
        // terminal Ochre was started from.
        #[cfg(target_os = "linux")]
        if knows_no_ask_password(&self.spec.program) {
            cmd.arg(NO_ASK_PASSWORD);
        }
        cmd.args(&self.spec.args)
            .stdin(if self.spec.stdin_pipe {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        crate::process::Tie::tie(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let held = Arc::new(AtomicBool::new(false));
        let stderr = Arc::new(Mutex::new(String::new()));
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            let held = held.clone();
            readers.push(std::thread::spawn(move || {
                let mut line = String::new();
                let mut out = BufReader::new(out);
                if out.read_line(&mut line).is_ok_and(|n| n > 0) {
                    held.store(true, Ordering::Release);
                }
                // `tail -f` ends, and the hold with it, once nobody reads its output.
                #[cfg(target_os = "linux")]
                let _ = std::io::copy(&mut out, &mut std::io::sink());
            }));
        }
        if let Some(mut err) = child.stderr.take() {
            let sink = stderr.clone();
            readers.push(std::thread::spawn(move || {
                let mut text = String::new();
                let _ = err.read_to_string(&mut text);
                *sink.lock().unwrap_or_else(|e| e.into_inner()) = text;
            }));
        }
        self.child = Some(Running {
            child,
            held,
            stderr,
            readers,
        });
        Ok(())
    }

    fn release(&mut self) {
        self.stop();
    }

    fn poll(&mut self) -> Poll {
        let Some(run) = self.child.as_mut() else {
            return Poll::Exited {
                code: -1,
                stderr: String::new(),
            };
        };
        match run.child.try_wait() {
            Ok(None) => Poll::Running {
                held: run.held.load(Ordering::Acquire),
            },
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(-1);
                let mut stderr = String::new();
                if let Some(mut run) = self.child.take() {
                    // The holder outlives a `systemd-inhibit` that someone else ended, with the
                    // pipes open. It is in the group its parent led.
                    #[cfg(target_os = "linux")]
                    crate::proc_net::signal_group(
                        run.child.id(),
                        ochre_terminal::procs::Signal::KILL,
                    );
                    for reader in run.readers.drain(..) {
                        let _ = reader.join();
                    }
                    stderr = run.stderr.lock().unwrap_or_else(|e| e.into_inner()).clone();
                }
                Poll::Exited { code, stderr }
            }
            Err(e) => Poll::Exited {
                code: -1,
                stderr: e.to_string(),
            },
        }
    }
}

/// T3's busy runs (preparing, starting, running): not a turn queued behind another or blocked on
/// the user.
fn busy(ochre: &Ochre) -> bool {
    ochre.read(|s| s.agents_busy())
}

impl Ochre {
    /// Starts keeping the computer awake while agents work. Only the owner process calls this,
    /// so tests and tools that open an engine never hold a real machine awake.
    pub fn start_keep_awake(&self) {
        tokio::spawn(run(self.clone()));
    }
}

async fn run(ochre: Ochre) {
    let Some(inhibitor) = inhibitor() else {
        return;
    };
    let mut rx = ochre.subscribe();
    let origin = Instant::now();
    let mut keep = KeepAwake::new(inhibitor);
    let mut is_busy = busy(&ochre);
    loop {
        let now = origin.elapsed();
        keep.update(
            now,
            is_busy && ochre.settings().keep_awake_while_agents_work,
        );
        let wake = keep.next_wake(now);
        let sleep = async {
            match wake {
                Some(at) => tokio::time::sleep(at.saturating_sub(origin.elapsed())).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            update = rx.recv() => match update {
                Ok(Update::Committed(events)) => {
                    if events.iter().any(|e| {
                        matches!(
                            e,
                            Event::TurnUpserted { .. }
                                | Event::RequestUpserted { .. }
                                | Event::TurnsRemoved { .. }
                                | Event::ThreadDeleted { .. }
                        )
                    }) {
                        is_busy = busy(&ochre);
                    }
                }
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => is_busy = busy(&ochre),
                Err(RecvError::Closed) => return,
            },
            _ = ochre.inner.settings_changed.notified() => {}
            _ = sleep => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct World {
        engages: u32,
        releases: u32,
        fail_engage: bool,
        exit: Option<(i32, String)>,
    }

    struct Fake(Rc<RefCell<World>>);

    impl Inhibitor for Fake {
        fn engage(&mut self) -> Result<(), String> {
            let mut w = self.0.borrow_mut();
            if w.fail_engage {
                return Err("no inhibitor".into());
            }
            w.engages += 1;
            Ok(())
        }
        fn release(&mut self) {
            self.0.borrow_mut().releases += 1;
        }
        fn poll(&mut self) -> Poll {
            match self.0.borrow_mut().exit.take() {
                Some((code, stderr)) => Poll::Exited { code, stderr },
                None => Poll::Running { held: true },
            }
        }
    }

    fn rig() -> (KeepAwake<Fake>, Rc<RefCell<World>>) {
        let world = Rc::new(RefCell::new(World::default()));
        (KeepAwake::new(Fake(world.clone())), world)
    }

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    /// `systemd-inhibit` starts the holder as its child; ended alone, it would leave that behind,
    /// and the lock with it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_released_hold_leaves_no_process() {
        use ochre_terminal::procs;
        let mut spec =
            inhibitor_command(Platform::Linux, std::process::id(), false).expect("a command");
        // In place of systemd-inhibit, which needs logind: skips its own options and runs the rest.
        let script = r#"while [ "${1#--}" != "$1" ]; do shift; done; "$@" & wait"#;
        let mut args = vec!["-c".to_owned(), script.to_owned(), "inhibit".to_owned()];
        args.append(&mut spec.args);
        spec.program = "sh".into();
        spec.args = args;
        let mut hold = ProcessInhibitor::new(spec);
        hold.engage().expect("starts");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match hold.poll() {
                Poll::Running { held: true } => break,
                Poll::Running { held: false } => {}
                Poll::Exited { code, stderr } => panic!("ended with {code}: {stderr}"),
            }
            assert!(std::time::Instant::now() < deadline, "never held");
            std::thread::sleep(Duration::from_millis(5));
        }
        let pid = hold.child.as_ref().expect("runs").child.id();
        // The shell writes its line before it becomes `tail`.
        let tree = loop {
            let tree = procs::tree(pid);
            if tree.iter().any(|p| p.name == "tail") {
                break tree;
            }
            assert!(std::time::Instant::now() < deadline, "{tree:?}");
            std::thread::sleep(Duration::from_millis(5));
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(tree.iter().all(procs::runs), "it holds until told");
        hold.release();
        assert!(!tree.iter().any(procs::runs));
        // Ended from outside, the parent alone.
        hold.engage().expect("starts");
        let pid = hold.child.as_ref().expect("runs").child.id();
        let tree = loop {
            let tree = procs::tree(pid);
            if tree.iter().any(|p| p.name == "tail") {
                break tree;
            }
            assert!(std::time::Instant::now() < deadline, "{tree:?}");
            std::thread::sleep(Duration::from_millis(5));
        };
        procs::signal(&procs::read(pid).expect("runs"), procs::Signal::KILL);
        while !matches!(hold.poll(), Poll::Exited { .. }) {
            assert!(std::time::Instant::now() < deadline, "still held");
            std::thread::sleep(Duration::from_millis(5));
        }
        while tree.iter().any(procs::runs) {
            assert!(std::time::Instant::now() < deadline, "the holder stayed");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn engages_when_busy_and_not_before() {
        let (mut k, w) = rig();
        k.update(s(0), false);
        assert_eq!(w.borrow().engages, 0);
        k.update(s(1), true);
        assert_eq!((w.borrow().engages, k.is_engaged()), (1, true));
        k.update(s(2), true);
        assert_eq!(w.borrow().engages, 1);
    }

    #[test]
    fn releases_only_after_the_grace() {
        let (mut k, w) = rig();
        k.update(s(0), true);
        k.update(s(10), false);
        k.poll(s(69));
        assert_eq!(w.borrow().releases, 0);
        k.poll(s(70));
        assert_eq!((w.borrow().releases, k.is_engaged()), (1, false));
        assert_eq!(k.next_wake(s(70)), None);
    }

    #[test]
    fn busy_again_inside_the_grace_keeps_one_hold() {
        let (mut k, w) = rig();
        k.update(s(0), true);
        k.update(s(10), false);
        k.update(s(40), true);
        k.poll(s(200));
        let w = w.borrow();
        assert_eq!((w.engages, w.releases), (1, 0));
    }

    #[test]
    fn turning_the_setting_off_also_waits_out_the_grace() {
        // The setting off is just "not wanted" to the controller.
        let (mut k, w) = rig();
        k.update(s(0), true);
        k.update(s(5), false);
        k.poll(s(64));
        assert!(k.is_engaged());
        k.poll(s(65));
        assert!(!k.is_engaged());
        assert_eq!(w.borrow().releases, 1);
        k.update(s(100), true);
        assert_eq!(w.borrow().engages, 2);
    }

    #[test]
    fn spawn_failures_back_off_from_5s_to_a_10_minute_cap() {
        let expected = [5, 10, 20, 40, 80, 160, 320, 600, 600];
        for (i, secs) in expected.iter().enumerate() {
            assert_eq!(backoff(i as u32 + 1), s(*secs));
        }
        let (mut k, w) = rig();
        w.borrow_mut().fail_engage = true;
        k.update(s(0), true);
        assert!(!k.is_engaged());
        assert_eq!(k.next_wake(s(0)), Some(s(5)));
        k.poll(s(4));
        assert_eq!(k.next_wake(s(4)), Some(s(5)));
        k.poll(s(5));
        assert_eq!(k.next_wake(s(5)), Some(s(15)));
        w.borrow_mut().fail_engage = false;
        k.poll(s(15));
        assert!(k.is_engaged());
        assert_eq!(w.borrow().engages, 1);
    }

    #[test]
    fn an_inhibitor_that_exits_is_retried_after_backoff() {
        let (mut k, w) = rig();
        k.update(s(0), true);
        w.borrow_mut().exit = Some((1, "no logind\n".into()));
        k.poll(s(1));
        assert!(!k.is_engaged());
        k.poll(s(5));
        assert_eq!(w.borrow().engages, 1);
        k.poll(s(6));
        assert!(k.is_engaged());
        assert_eq!(w.borrow().engages, 2);
        k.update(s(7), false);
        k.poll(s(70));
        assert_eq!(w.borrow().releases, 1);
    }

    #[test]
    fn a_new_hold_starts_with_a_fresh_backoff() {
        let (mut k, w) = rig();
        w.borrow_mut().fail_engage = true;
        k.update(s(0), true);
        k.poll(s(5));
        k.update(s(6), false);
        k.poll(s(66));
        k.update(s(100), true);
        assert_eq!(k.next_wake(s(100)), Some(s(105)));
    }

    #[test]
    fn commands_match_t3() {
        let mac = inhibitor_command(Platform::MacOs, 42, false).expect("mac");
        assert_eq!(mac.args[1], r#"echo && exec caffeinate -i -w "$0""#);
        assert_eq!(mac.args[2], "42");
        let linux = inhibitor_command(Platform::Linux, 42, false).expect("linux");
        assert_eq!(linux.program, PathBuf::from("systemd-inhibit"));
        assert_eq!(
            linux.args[..4],
            [
                "--what=sleep",
                "--who=Ochre",
                "--why=Agents are working",
                "--mode=block"
            ]
        );
        let wsl = inhibitor_command(Platform::Linux, 42, true).expect("wsl");
        assert_eq!(wsl.program, PathBuf::from("powershell.exe"));
        assert!(wsl.args[3].contains("2147483649"));
        assert!(wsl.stdin_pipe && wsl.args[3].ends_with("[Console]::In.ReadToEnd()"));
        assert_eq!(inhibitor_command(Platform::Other, 42, false), None);
    }
}
