//! Linux's process table, read from `/proc`: whole trees and sessions, and signals that reach only
//! the process they were meant for. The engine uses it too.

use std::collections::HashSet;

pub use rustix::process::Signal;
use rustix::process::{Pid, kill_process};

/// One process as `/proc/<pid>/stat` tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    /// The session, named by the pid of its leader.
    pub sid: u32,
    /// The process group in the foreground of its terminal; 0 without one.
    pub foreground: u32,
    /// Clock ticks from boot to its start: with the pid, which process this is.
    pub start: u64,
    pub zombie: bool,
    /// At most 15 bytes.
    pub name: String,
}

fn parse(pid: u32, stat: &[u8]) -> Option<Proc> {
    // The name stands in brackets and may hold any byte, brackets too.
    let open = stat.iter().position(|b| *b == b'(')?;
    let close = stat.iter().rposition(|b| *b == b')')?;
    let name = String::from_utf8_lossy(stat.get(open + 1..close)?).into_owned();
    let rest = std::str::from_utf8(stat.get(close + 1..)?).ok()?;
    let fields: Vec<&str> = rest.split_ascii_whitespace().collect();
    let number = |at: usize| fields.get(at)?.parse::<u32>().ok();
    Some(Proc {
        pid,
        zombie: matches!(*fields.first()?, "Z" | "X"),
        ppid: number(1)?,
        pgid: number(2)?,
        sid: number(3)?,
        // -1 without a terminal.
        foreground: number(5).unwrap_or(0),
        start: fields.get(19)?.parse().ok()?,
        name,
    })
}

/// The process with this pid, if there is one.
pub fn read(pid: u32) -> Option<Proc> {
    parse(pid, &std::fs::read(format!("/proc/{pid}/stat")).ok()?)
}

/// Every process of the machine. No process is opened for it.
pub fn all() -> Vec<Proc> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| read(e.file_name().to_str()?.parse().ok()?))
        .collect()
}

/// Adds everything that descends from the processes in `found`.
pub fn with_descendants(table: &[Proc], found: &mut HashSet<u32>) {
    loop {
        let before = found.len();
        for p in table {
            if found.contains(&p.ppid) {
                found.insert(p.pid);
            }
        }
        if found.len() == before {
            return;
        }
    }
}

/// `root` and everything below it.
pub fn tree(root: u32) -> Vec<Proc> {
    let mut table = all();
    let mut found = HashSet::from([root]);
    with_descendants(&table, &mut found);
    table.retain(|p| found.contains(&p.pid));
    table
}

/// Whether this very process still runs, not a later one with its pid.
pub fn runs(p: &Proc) -> bool {
    read(p.pid).is_some_and(|now| now.start == p.start && !now.zombie)
}

/// Signals this very process.
pub fn signal(p: &Proc, signal: Signal) {
    let pid = i32::try_from(p.pid).ok().and_then(Pid::from_raw);
    if let Some(pid) = pid.filter(|_| runs(p)) {
        let _ = kill_process(pid, signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_may_hold_brackets_and_spaces() {
        let stat = b"7 (a) (b c) S 1 7 7 34816 9 4194560 1 0 0 0 1 2 0 0 20 0 1 0 12345 1 1 1";
        let p = parse(7, stat).expect("parses");
        assert_eq!((p.name.as_str(), p.ppid, p.sid), ("a) (b c", 1, 7));
        assert_eq!((p.foreground, p.start, p.zombie), (9, 12345, false));
    }

    #[test]
    fn a_tree_holds_the_children_and_a_reused_pid_is_not_signalled() {
        let mut shell = std::process::Command::new("sh")
            .args(["-c", "sleep 60 & wait"])
            .spawn()
            .expect("sh");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let sleeper = loop {
            let tree = tree(shell.id());
            if let Some(p) = tree.iter().find(|p| p.name == "sleep") {
                break p.clone();
            }
            assert!(std::time::Instant::now() < deadline, "{tree:?}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(sleeper.ppid, shell.id());
        let other = Proc {
            start: sleeper.start + 1,
            ..sleeper.clone()
        };
        signal(&other, Signal::KILL);
        assert!(runs(&sleeper));
        signal(&sleeper, Signal::KILL);
        assert!(shell.wait().expect("ends").success());
    }
}
