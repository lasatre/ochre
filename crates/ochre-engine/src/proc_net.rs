//! The machine's TCP listeners and processes on Linux, read from `/proc` as T3 does: nothing to
//! install, no program started every 3 s, and it works where `lsof` is missing.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use ochre_core::ThreadId;
use ochre_terminal::procs::{self, Proc};

use crate::port_scanner::{AGENT_THREAD_ENV, Listener, Owner, ProcRow, Root, Table};

/// How often a socket is looked for in vain before it counts as another user's (T3's
/// `SOCKET_OWNER_ATTEMPTS`).
const ATTEMPTS: u8 = 3;

/// Whether an address of `/proc/net/tcp` is a loopback one or the wildcard. Each group of eight
/// digits is a word in the machine's own byte order.
fn is_local(address: &str) -> bool {
    let mut bytes = Vec::with_capacity(16);
    for word in address.as_bytes().chunks(8) {
        let word = std::str::from_utf8(word).ok();
        let Some(word) = word.and_then(|w| u32::from_str_radix(w, 16).ok()) else {
            return false;
        };
        bytes.extend_from_slice(&word.to_ne_bytes());
    }
    let loopback: &[u8] = match bytes.len() {
        4 => &[127, 0, 0, 1],
        16 => &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        _ => return false,
    };
    bytes == loopback || bytes.iter().all(|b| *b == 0)
}

/// The port and socket inode of each local listener in `/proc/net/tcp` or `/proc/net/tcp6`.
fn parse(raw: &str) -> Vec<(u16, u64)> {
    raw.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_ascii_whitespace().collect();
            // 0A is LISTEN.
            if *fields.get(3)? != "0A" {
                return None;
            }
            let (address, port) = fields.get(1)?.split_once(':')?;
            let port = u16::from_str_radix(port, 16).ok().filter(|p| *p > 0)?;
            let inode = fields.get(9)?.parse().ok()?;
            is_local(address).then_some((port, inode))
        })
        .collect()
}

#[derive(Default)]
struct Sockets {
    owners: HashMap<u64, Proc>,
    misses: HashMap<u64, u8>,
}

/// Which process holds each of these sockets: the oldest number when several share it, as a
/// server and its workers do. Another user's processes do not say.
fn find_owners(wanted: &HashSet<u64>) -> HashMap<u64, Proc> {
    let mut found: HashMap<u64, Proc> = HashMap::new();
    let mut processes = procs::all();
    processes.sort_by_key(|p| p.pid);
    for p in processes {
        if found.len() == wanted.len() {
            break;
        }
        let Ok(files) = std::fs::read_dir(format!("/proc/{}/fd", p.pid)) else {
            continue;
        };
        for file in files.flatten() {
            let Ok(target) = std::fs::read_link(file.path()) else {
                continue;
            };
            let inode = target
                .to_str()
                .and_then(|t| t.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok());
            if let Some(inode) = inode.filter(|i| wanted.contains(i)) {
                found.entry(inode).or_insert_with(|| p.clone());
            }
        }
    }
    found
}

/// The local listeners, or `None` when they could not all be read.
pub fn listeners() -> Option<Vec<Listener>> {
    let mut sockets = parse(&std::fs::read_to_string("/proc/net/tcp").ok()?);
    match std::fs::read_to_string("/proc/net/tcp6") {
        Ok(raw) => sockets.extend(parse(&raw)),
        // A system without IPv6 has none.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    static KNOWN: OnceLock<Mutex<Sockets>> = OnceLock::new();
    let mut known = KNOWN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let inodes: HashSet<u64> = sockets.iter().map(|(_, inode)| *inode).collect();
    known
        .owners
        .retain(|inode, p| inodes.contains(inode) && procs::runs(p));
    known.misses.retain(|inode, _| inodes.contains(inode));
    // Every process is looked at only when a socket turns up that nobody was seen to hold.
    let unseen: HashSet<u64> = inodes
        .into_iter()
        .filter(|i| {
            !known.owners.contains_key(i) && known.misses.get(i).is_none_or(|n| *n < ATTEMPTS)
        })
        .collect();
    if !unseen.is_empty() {
        let found = find_owners(&unseen);
        for inode in unseen.iter().filter(|i| !found.contains_key(i)) {
            *known.misses.entry(*inode).or_default() += 1;
        }
        known.owners.extend(found);
    }
    let mut out: Vec<Listener> = sockets
        .into_iter()
        .map(|(port, inode)| Listener {
            port,
            pid: known.owners.get(&inode).map(|p| p.pid),
            name: None,
        })
        .collect();
    // A port keeps the first process seen on it: one that is known.
    out.sort_by_key(|l| (l.port, l.pid.is_none()));
    Some(out)
}

/// Every process with its command line.
pub fn table() -> Table {
    procs::all()
        .into_iter()
        .filter(|p| !p.zombie)
        .map(|p| {
            let raw = std::fs::read(format!("/proc/{}/cmdline", p.pid)).unwrap_or_default();
            let command = String::from_utf8_lossy(&raw)
                .trim_end_matches('\0')
                .replace('\0', " ");
            // The kernel cuts its own name for a process at 15 bytes, and programs rename their
            // main thread.
            let name = raw
                .split(|b| *b == 0)
                .next()
                .and_then(|first| first.rsplit(|b| *b == b'/').next())
                .filter(|name| !name.is_empty())
                .map_or(p.name, |name| String::from_utf8_lossy(name).into_owned());
            let row = ProcRow {
                ppid: p.ppid,
                pgid: p.pgid,
                // Since boot; only compared with each other. A tick is 10 ms on every Linux.
                start_ms: p.start * 10,
                name,
                command,
            };
            (p.pid, row)
        })
        .collect()
}

/// The thread of a server whose parent is gone, by the variable everything started for a thread
/// inherits (T3 goes by it alone). An agent's shell ends right after `npm run dev &`, and nothing
/// else says then where the server came from.
pub fn orphan_owner(pid: u32, table: &Table, roots: &[Root]) -> Option<Owner> {
    let row = table.get(&pid)?;
    let own_group = |root: &Root| {
        matches!(root.owner, Owner::Agent(_))
            && table.get(&root.pid).is_some_and(|r| r.pgid == row.pgid)
    };
    let mut at = pid;
    let mut seen = HashSet::new();
    // What still hangs below Ochre or one of its processes is judged by its parents.
    while let Some(row) = table.get(&at) {
        if at == std::process::id() || roots.iter().any(|r| r.pid == at) {
            return None;
        }
        if !seen.insert(at) {
            break;
        }
        at = row.ppid;
    }
    if roots.iter().any(own_group) {
        return None;
    }
    let environment = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let thread = environment.split(|b| *b == 0).find_map(|entry| {
        let entry = std::str::from_utf8(entry).ok()?;
        entry.strip_prefix(AGENT_THREAD_ENV)?.strip_prefix('=')
    })?;
    (!thread.is_empty()).then(|| Owner::Agent(ThreadId::from(thread)))
}

/// Signals a process group; whether it reached any of it.
pub fn signal_group(group: u32, signal: procs::Signal) -> bool {
    i32::try_from(group)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .is_some_and(|group| rustix::process::kill_process_group(group, signal).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn listeners_are_the_loopback_and_wildcard_ones() {
        // As a little-endian machine prints them.
        let word = |b: [u8; 4]| format!("{:08X}", u32::from_ne_bytes(b));
        let v6 = |last: u8| format!("{0}{0}{0}{1}", word([0; 4]), word([0, 0, 0, last]));
        let line = |address: String, port: u16, state: &str, inode: u64| {
            format!(
                "   0: {address}:{port:04X} 00000000:0000 {state} 00000000:00000000 00:00000000 00000000  1000        0 {inode} 1 0000000000000000 100 0 0 10 0\n"
            )
        };
        let raw = [
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n".to_owned(),
            line(word([127, 0, 0, 1]), 3000, "0A", 11),
            line(word([0, 0, 0, 0]), 8080, "0A", 12),
            line(word([127, 0, 0, 53]), 53, "0A", 13),
            line(word([192, 168, 1, 5]), 4000, "0A", 14),
            line(word([127, 0, 0, 1]), 5000, "01", 15),
            line(v6(1), 5173, "0A", 16),
            line(v6(0), 5174, "0A", 17),
            line(v6(2), 5175, "0A", 18),
        ]
        .concat();
        assert_eq!(
            parse(&raw),
            [(3000, 11), (8080, 12), (5173, 16), (5174, 17)]
        );
    }

    #[test]
    fn a_listener_of_this_process_is_found_with_its_pid() {
        let server = TcpListener::bind("127.0.0.1:0").expect("listens");
        let port = server.local_addr().expect("address").port();
        let pid_of = || {
            let all = listeners().expect("read");
            all.iter().find(|l| l.port == port).map(|l| l.pid)
        };
        assert_eq!(pid_of(), Some(Some(std::process::id())));
        drop(server);
        assert_eq!(pid_of(), None);
    }

    #[test]
    fn a_server_whose_shell_is_gone_belongs_to_its_thread_by_its_environment() {
        let output = std::process::Command::new("sh")
            .args(["-c", "sleep 60 >/dev/null 2>&1 & echo $!"])
            .env(AGENT_THREAD_ENV, "thread-1")
            .output()
            .expect("sh");
        let pid: u32 = String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse()
            .expect("a pid");
        let process = procs::read(pid).expect("runs");
        let owner = orphan_owner(pid, &table(), &[]);
        let row = table().remove(&pid);
        procs::signal(&process, procs::Signal::KILL);
        assert_eq!(owner, Some(Owner::Agent(ThreadId::from("thread-1"))));
        assert_eq!(row.expect("listed").command, "sleep 60");
        // A child of this process is judged by its parents.
        assert_eq!(orphan_owner(std::process::id(), &table(), &[]), None);
    }
}
