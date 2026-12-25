//! One headless Chromium as a child process, spoken to over the pipe it was started with: no
//! debugging port that another program could attach to.
//!
//! It ends with Ochre however Ochre ends: a normal end asks it to close, and the kernel signals
//! it when the thread that started it is gone, which is also so after a SIGKILL.

use std::collections::{HashSet, VecDeque};
use std::io::{PipeReader, PipeWriter, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::frames::Frames;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// How long a browser that was asked to close may take.
const CLOSING: Duration = Duration::from_secs(4);

pub fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The way commands go to the browser, from any thread.
pub struct Link {
    out: Mutex<Option<Sender<Vec<u8>>>>,
    next: AtomicU64,
}

impl Link {
    /// Sends a command; its answer carries the returned number.
    pub fn send(&self, method: &str, params: &Value, session: Option<&str>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        if let Some(out) = locked(&self.out).as_ref() {
            let _ = out.send(bytes);
        }
        id
    }
}

/// What came from the browser, for the UI thread.
pub enum Arrived {
    Message(Value),
    /// The browser is gone; what it last said on its error output.
    Ended(String),
}

/// The folders a browser is running on. Two browsers must not share one, and one that was asked
/// to close may still be writing.
static RUNNING: (Mutex<Option<HashSet<PathBuf>>>, Condvar) = (Mutex::new(None), Condvar::new());

fn wait_for_folder(dir: &Path) {
    let until = Instant::now() + CLOSING * 2;
    let mut running = locked(&RUNNING.0);
    while running.as_ref().is_some_and(|r| r.contains(dir)) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        running = RUNNING
            .1
            .wait_timeout(running, left)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
    running.get_or_insert_default().insert(dir.to_owned());
}

fn free_folder(dir: &Path) {
    if let Some(running) = locked(&RUNNING.0).as_mut() {
        running.remove(dir);
    }
    RUNNING.1.notify_all();
}

/// The process id while it runs. It is taken out before the process is reaped, so a signal
/// never reaches a stranger that got the same number.
type Running = Arc<Mutex<Option<libc::pid_t>>>;

pub struct Process {
    pub link: Arc<Link>,
    pub frames: Frames,
    inbox: Arc<Mutex<VecDeque<Arrived>>>,
    running: Running,
}

impl Process {
    /// Starts `program` on the profile folder `dir`. It is ready at once: commands wait in the
    /// pipe, and a start that fails arrives as [`Arrived::Ended`].
    pub fn start(program: PathBuf, dir: PathBuf, args: Vec<String>, wake: Wake) -> Self {
        let (out, commands) = channel();
        let link = Arc::new(Link {
            out: Mutex::new(Some(out)),
            next: AtomicU64::new(1),
        });
        let frames = Frames::new(link.clone());
        let inbox: Arc<Mutex<VecDeque<Arrived>>> = Arc::default();
        let running: Running = Arc::default();
        let deliver = {
            let inbox = inbox.clone();
            move |arrived| {
                locked(&inbox).push_back(arrived);
                wake();
            }
        };
        let (feed, pid) = (frames.clone(), running.clone());
        // The kernel ends the browser when this thread ends, so it stays for as long as it runs.
        std::thread::spawn(move || {
            wait_for_folder(&dir);
            let last_words = run(&program, &dir, &args, commands, &feed, &deliver, &pid)
                .unwrap_or_else(|error| format!("{} did not start: {error}", program.display()));
            free_folder(&dir);
            feed.end();
            deliver(Arrived::Ended(last_words));
        });
        Self {
            link,
            frames,
            inbox,
            running,
        }
    }

    pub fn take(&self) -> VecDeque<Arrived> {
        std::mem::take(&mut *locked(&self.inbox))
    }

    #[cfg(test)]
    pub fn pid(&self) -> Option<libc::pid_t> {
        *locked(&self.running)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.link.send("Browser.close", &json!({}), None);
        // The writer sends what is left and closes the pipe.
        locked(&self.link.out).take();
        let running = self.running.clone();
        std::thread::spawn(move || {
            let until = Instant::now() + CLOSING;
            while locked(&running).is_some() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
            if let Some(pid) = *locked(&running) {
                end_group(pid);
            }
        });
    }
}

fn end_group(pid: libc::pid_t) {
    // SAFETY: `killpg` takes plain numbers; the group is the one this process was started with.
    unsafe { libc::killpg(pid, libc::SIGKILL) };
}

fn command(
    program: &Path,
    dir: &Path,
    args: &[String],
    from_us: &PipeReader,
    to_us: &PipeWriter,
) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .arg("--remote-debugging-pipe")
        .arg(format!("--user-data-dir={}", dir.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        // A group of its own, to end with everything it started.
        .process_group(0);
    let (from_us, to_us) = (from_us.as_raw_fd(), to_us.as_raw_fd());
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: the closure runs between fork and exec and makes only async-signal-safe calls on
    // numbers it owns: the two pipe ends stay open in the parent until after the spawn.
    unsafe {
        command.pre_exec(move || {
            // Chromium reads commands from 3 and writes to 4. The ends may be those numbers
            // themselves, so they step aside first; a duplicate is inherited, the original not.
            let read = libc::fcntl(from_us, libc::F_DUPFD_CLOEXEC, 10);
            let write = libc::fcntl(to_us, libc::F_DUPFD_CLOEXEC, 10);
            if read < 0 || write < 0 || libc::dup2(read, 3) < 0 || libc::dup2(write, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
    command
}

/// Runs the browser until it ends; what it last said.
fn run(
    program: &Path,
    dir: &Path,
    args: &[String],
    commands: Receiver<Vec<u8>>,
    frames: &Frames,
    deliver: &(impl Fn(Arrived) + Clone + Send + 'static),
    pid: &Running,
) -> std::io::Result<String> {
    std::fs::create_dir_all(dir)?;
    let (from_us, mut writer) = std::io::pipe()?;
    let (reader, to_us) = std::io::pipe()?;
    // SAFETY: both numbers are pipes this function owns; a larger buffer is only a wish.
    unsafe {
        libc::fcntl(reader.as_raw_fd(), libc::F_SETPIPE_SZ, 1 << 20);
        libc::fcntl(writer.as_raw_fd(), libc::F_SETPIPE_SZ, 1 << 20);
    }
    let mut tries = 0;
    let mut child = loop {
        match command(program, dir, args, &from_us, &to_us).spawn() {
            // Just written, and a program started meanwhile still holds the open file.
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 40 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            other => break other?,
        }
    };
    drop((from_us, to_us));
    let id = child.id() as libc::pid_t;
    *locked(pid) = Some(id);

    std::thread::spawn(move || {
        for bytes in commands {
            if writer.write_all(&bytes).is_err() {
                break;
            }
        }
    });
    let reading = {
        let (frames, deliver) = (frames.clone(), deliver.clone());
        std::thread::spawn(move || read(reader, &frames, &deliver))
    };
    let said = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let (mut kept, mut buffer) = (Vec::new(), [0; 4096]);
            while let Ok(n @ 1..) = stderr.read(&mut buffer) {
                kept.extend_from_slice(&buffer[..n]);
                let extra = kept.len().saturating_sub(8192);
                kept.drain(..extra);
            }
            String::from_utf8_lossy(&kept).into_owned()
        })
    });

    // SAFETY: a zeroed `siginfo_t` is a valid one to be written to, and the id is our child's.
    // `WNOWAIT` leaves it unreaped, so its number stays its own until it is taken out below.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        while libc::waitid(
            libc::P_PID,
            id as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOWAIT,
        ) < 0
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
        {}
    }
    {
        let mut pid = locked(pid);
        // Its helpers end by themselves when it does; one that hangs goes now.
        end_group(id);
        *pid = None;
    }
    let status = child.wait()?;
    let _ = reading.join();
    let mut words = said.and_then(|s| s.join().ok()).unwrap_or_default();
    if words.trim().is_empty() {
        words = format!("the browser ended ({status})");
    }
    Ok(words)
}

/// Reads messages, each ended by a NUL, until the pipe closes. Pictures go to the decoder.
fn read(mut pipe: PipeReader, frames: &Frames, deliver: &impl Fn(Arrived)) {
    let mut pending: Vec<u8> = Vec::new();
    let mut buffer = vec![0; 256 * 1024];
    while let Ok(n @ 1..) = pipe.read(&mut buffer) {
        let mut rest = &buffer[..n];
        while let Some(end) = rest.iter().position(|b| *b == 0) {
            pending.extend_from_slice(&rest[..end]);
            rest = &rest[end + 1..];
            if let Ok(message) = serde_json::from_slice::<Value>(&pending)
                && let Some(message) = frames.offer(message)
            {
                deliver(Arrived::Message(message));
            }
            pending.clear();
        }
        pending.extend_from_slice(rest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stand_in(script: &str) -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("chromium");
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("mode");
        (dir, file)
    }

    fn until<T>(mut look: impl FnMut() -> Option<T>) -> T {
        for _ in 0..1000 {
            if let Some(found) = look() {
                return found;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("it never came");
    }

    #[test]
    fn commands_go_in_on_3_and_messages_come_out_on_4() {
        let (dir, program) = stand_in("head -z -n1 <&3 >&4");
        let process = Process::start(program, dir.path().join("p"), vec![], Arc::new(|| {}));
        process.link.send("A.b", &json!({"c": 1}), Some("s"));
        let message = until(|| match process.take().pop_front() {
            Some(Arrived::Message(message)) => Some(message),
            _ => None,
        });
        assert_eq!(
            message,
            json!({"id": 1, "method": "A.b", "params": {"c": 1}, "sessionId": "s"})
        );
    }

    #[test]
    fn a_browser_that_cannot_start_says_why() {
        let (dir, program) = stand_in("echo No usable sandbox >&2; exit 1");
        let ended = |program: PathBuf| {
            let process = Process::start(program, dir.path().join("p"), vec![], Arc::new(|| {}));
            until(|| match process.take().pop_front() {
                Some(Arrived::Ended(words)) => Some(words),
                _ => None,
            })
        };
        assert_eq!(ended(program), "No usable sandbox\n");
        assert!(ended("/no/such/program".into()).contains("did not start"));
    }

    #[test]
    fn dropping_it_ends_a_browser_that_ignores_the_request_and_its_children() {
        let (dir, program) = stand_in("trap '' TERM; sleep 600 & echo $! > \"$0.child\"; wait");
        let process = Process::start(
            program.clone(),
            dir.path().join("p"),
            vec![],
            Arc::new(|| {}),
        );
        let child = until(|| {
            let id = std::fs::read_to_string(format!("{}.child", program.display())).ok()?;
            id.trim().parse::<i32>().ok()
        });
        let running = process.running.clone();
        drop(process);
        until(|| locked(&running).is_none().then_some(()));
        until(|| {
            let state = std::fs::read_to_string(format!("/proc/{child}/stat")).unwrap_or_default();
            (state.is_empty() || state.contains(") Z ")).then_some(())
        });
    }
}
