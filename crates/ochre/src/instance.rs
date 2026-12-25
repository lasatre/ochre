//! One window for a data directory on Linux: a second start brings the first one forward. The
//! window holds `runtime/window.lock`, which names the socket it listens on; a second start sends
//! it what the desktop gave to raise a window with.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::Context;
use ochre_ui::WindowRequest;

const LOCK_FILE: &str = "window.lock";
const ANSWER: &str = "ok\n";
/// Longer than any token; a line without an end must not fill the memory.
const LINE_MAX: u64 = 4096;
/// How long a first start may take from its lock to its socket, and a window from its close to
/// the end of its lock.
const PATIENCE: Duration = Duration::from_secs(3);

/// The place of the one window. Dropping it lets the next start open one.
/// A window that closes ends the process without dropping anything, and the next start clears up.
pub struct Instance {
    socket: PathBuf,
    _lock: File,
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

pub enum Claim {
    First(Instance, Receiver<WindowRequest>, Sender<WindowRequest>),
    /// The window that is open came forward.
    Second,
    /// A window is open and does not answer.
    Silent,
}

fn runtime(home: &Path) -> PathBuf {
    home.join("runtime")
}

/// A socket's path may have about 100 bytes, which a data directory can exceed.
fn socket_path(home: &Path) -> PathBuf {
    let folder = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .unwrap_or_else(|| runtime(home));
    folder.join(format!("ochre-window-{}.sock", std::process::id()))
}

/// The desktop's permission to bring a window forward: Wayland's token or X11's start-up id.
fn token() -> String {
    ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|token| !token.is_empty() && !token.contains('\n'))
        .unwrap_or_default()
}

fn ask(home: &Path, token: &str) -> std::io::Result<bool> {
    let socket = std::fs::read_to_string(runtime(home).join(LOCK_FILE))?;
    let mut stream = UnixStream::connect(socket.trim_end_matches('\n'))?;
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    writeln!(stream, "{token}")?;
    let mut answer = String::new();
    stream.take(LINE_MAX).read_to_string(&mut answer)?;
    Ok(answer == ANSWER)
}

/// Brings the open window forward, if there is one.
pub fn raise(home: &Path) -> bool {
    ask(home, &token()).unwrap_or(false)
}

/// Becomes the one window of `home`, or brings the one that is open forward.
pub fn claim(home: &Path) -> anyhow::Result<Claim> {
    let folder = runtime(home);
    std::fs::create_dir_all(&folder).with_context(|| folder.display().to_string())?;
    let path = folder.join(LOCK_FILE);
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| path.display().to_string())?;
    let (token, deadline) = (token(), Instant::now() + PATIENCE);
    while lock.try_lock().is_err() {
        if ask(home, &token).unwrap_or(false) {
            return Ok(Claim::Second);
        }
        if Instant::now() >= deadline {
            return Ok(Claim::Silent);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // A crash leaves its socket behind.
    if let Ok(old) = std::fs::read_to_string(&path)
        && is_socket(Path::new(old.trim_end_matches('\n')))
    {
        let _ = std::fs::remove_file(old.trim_end_matches('\n'));
    }
    let socket = socket_path(home);
    let listener = UnixListener::bind(&socket).with_context(|| socket.display().to_string())?;
    lock.set_len(0)?;
    writeln!(&lock, "{}", socket.display())?;
    let (send, requests) = channel();
    let raise = send.clone();
    std::thread::Builder::new()
        .name("ochre-instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = answer(stream, &raise);
            }
        })?;
    let instance = Instance {
        socket,
        _lock: lock,
    };
    Ok(Claim::First(instance, requests, send))
}

fn is_socket(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    path.is_absolute()
        && std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

fn answer(stream: UnixStream, raise: &Sender<WindowRequest>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let mut line = String::new();
    BufReader::new((&stream).take(LINE_MAX)).read_line(&mut line)?;
    let Some(token) = line.strip_suffix('\n') else {
        return Ok(());
    };
    let token = (!token.is_empty()).then(|| token.to_owned());
    if raise.send(WindowRequest::Raise(token)).is_ok() {
        (&stream).write_all(ANSWER.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn a_second_start_raises_the_first_and_a_crash_leaves_no_trace() {
        let home = tempfile::tempdir().unwrap();
        assert!(!raise(home.path()));
        let Claim::First(first, requests, _) = claim(home.path()).unwrap() else {
            panic!("nobody else is there");
        };
        assert!(matches!(claim(home.path()).unwrap(), Claim::Second));
        assert!(matches!(
            requests.recv_timeout(PATIENCE).unwrap(),
            WindowRequest::Raise(_)
        ));
        assert!(ask(home.path(), "a token").unwrap());
        assert_eq!(
            requests.recv_timeout(PATIENCE).unwrap(),
            WindowRequest::Raise(Some("a token".into()))
        );
        let socket = first.socket.clone();
        drop(first);
        assert!(!socket.exists());
        // What a crash leaves: a lock that is free, and a socket nobody listens on.
        drop(UnixListener::bind(&socket).unwrap());
        assert!(matches!(claim(home.path()).unwrap(), Claim::First(..)));
    }

    #[test]
    fn a_window_that_does_not_answer_is_said_to_be_silent() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(runtime(home.path())).unwrap();
        let lock = File::create(runtime(home.path()).join(LOCK_FILE)).unwrap();
        lock.try_lock().unwrap();
        assert!(matches!(claim(home.path()).unwrap(), Claim::Silent));
    }
}
