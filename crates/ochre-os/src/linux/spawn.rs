//! Starting programs that live on after Ochre.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::entries::Dirs;
use super::session;

/// Set by the background service for its owner.
const SERVICE: &str = "OCHRE_SERVICE_LAUNCHER";

/// Starts `program` in a session of its own, with the user's environment and screen.
fn start(program: &Path, args: &[String], cwd: Option<&Path>) -> std::io::Result<Child> {
    let scope =
        std::env::var_os(SERVICE).and_then(|_| Dirs::from_process().find_program("systemd-run"));
    let mut command = match scope {
        // systemd ends everything a service started when it stops the service.
        Some(scope) => {
            let mut command = Command::new(scope);
            command
                .args(["--user", "--scope", "--quiet", "--collect", "--"])
                .arg(program);
            command
        }
        None => Command::new(program),
    };
    command.args(args);
    crate::clean_env::apply(&mut command);
    command
        .envs(session::vars())
        .env_remove(SERVICE)
        // An inherited one makes Electron editors run as Node and exit.
        .env_remove("ELECTRON_RUN_AS_NODE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(cwd) = cwd.filter(|c| c.is_dir()) {
        command.current_dir(cwd);
    }
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` is safe to call between fork and exec, and touches no memory.
    unsafe {
        command.pre_exec(|| {
            // It fails only for a leader of a process group, which a new child is not.
            libc::setsid();
            Ok(())
        });
    }
    command.spawn()
}

/// Ends the zombie a program leaves when it exits before Ochre does.
fn reap(mut child: Child) {
    let _ = std::thread::Builder::new()
        .name("ochre-reap".into())
        .stack_size(64 * 1024)
        .spawn(move || child.wait());
}

pub(crate) fn detached(program: &Path, args: &[String], cwd: Option<&Path>) -> std::io::Result<()> {
    start(program, args, cwd).map(reap)
}

/// Opens `target` with the program the desktop has for it. The helpers may stay as long as that
/// program runs, so only a failure in the first moments is one.
pub(crate) fn open(target: &str) -> Result<(), String> {
    let dirs = Dirs::from_process();
    let helper = [("xdg-open", None), ("gio", Some("open"))]
        .into_iter()
        .find_map(|(name, verb)| Some((dirs.find_program(name)?, verb)));
    let Some((program, verb)) = helper else {
        return Err("`xdg-open` is not installed (package xdg-utils)".to_owned());
    };
    let args: Vec<String> = verb
        .into_iter()
        .chain([target])
        .map(str::to_owned)
        .collect();
    let mut child = start(&program, &args, None).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!("{} failed ({status})", program.display()));
            }
            _ => std::thread::sleep(Duration::from_millis(25)),
        }
    }
    reap(child);
    Ok(())
}

/// The first program of `command` and the rest of it.
pub(crate) fn split(command: Vec<String>, dirs: &Dirs) -> Option<(PathBuf, Vec<String>)> {
    let mut words = command.into_iter();
    let program = dirs.find_program(&words.next()?)?;
    Some((program, words.collect()))
}

#[cfg(test)]
mod tests {
    use super::super::entries::testing::Desk;
    use super::*;

    #[test]
    fn a_program_gets_a_session_of_its_own_and_its_folder() {
        let desk = Desk::new();
        let out = desk.dir.path().join("out");
        let line = format!(
            "echo \"$(ps -o sid= -p $$) $$ $PWD\" > '{0}.tmp'; mv '{0}.tmp' '{0}'",
            out.display()
        );
        detached(
            Path::new("/bin/sh"),
            &["-c".into(), line],
            Some(desk.dir.path()),
        )
        .expect("start");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !out.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let text = std::fs::read_to_string(&out).expect("written");
        let words: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(words[0], words[1], "its session is its own: {text}");
        assert_eq!(
            Path::new(words[2]),
            std::fs::canonicalize(desk.dir.path()).expect("dir")
        );
    }
}
