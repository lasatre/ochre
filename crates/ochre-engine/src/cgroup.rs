//! What Linux lets this process use: the CPUs it may run on and the limits of its control groups
//! (T3's `HostResources.ts`). In a container, or a service or session with limits, the machine's
//! own numbers say little about when work stalls. Only cgroup v2 has these files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The files read, below a folder that is `/` outside tests.
pub struct Files {
    proc: PathBuf,
    /// Where cgroup v2 is mounted, and this process's own group there.
    root: PathBuf,
    own: Option<PathBuf>,
}

fn number(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

/// The value after `key ` at a line's start.
fn field(text: &str, key: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| number(l.strip_prefix(key)?.strip_prefix(' ')?))
}

/// A field of `/proc/meminfo` in kB.
fn kilobytes(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|l| {
        let value = l.strip_prefix(key)?.strip_prefix(':')?;
        number(value.trim_end().strip_suffix("kB")?)
    })
}

/// Linux's list syntax: `0-3,8,10-11`.
fn cpu_list(list: &str) -> Option<BTreeSet<u32>> {
    let mut cpus = BTreeSet::new();
    for range in list.trim().split(',') {
        let (from, to) = range.split_once('-').unwrap_or((range, range));
        cpus.extend(from.parse::<u32>().ok()?..=to.parse::<u32>().ok()?);
    }
    Some(cpus)
}

/// The mount point of cgroup v2 in `/proc/self/mountinfo`. systemd's hybrid layout has the old
/// controllers in the usual place and v2 in `unified` below it.
fn cgroup2_mount(mountinfo: &str) -> PathBuf {
    let usual = "/sys/fs/cgroup";
    let mounts: Vec<String> = mountinfo
        .lines()
        .filter(|l| l.contains(" - cgroup2 "))
        .filter_map(|l| l.split(' ').nth(4))
        // The kernel writes a space in a path as this.
        .map(|m| m.replace("\\040", " "))
        .collect();
    if mounts.iter().any(|m| m == usual) {
        return usual.into();
    }
    mounts.first().map_or(usual, String::as_str).into()
}

/// CPUs a group may use (`cpu.max`), and the microseconds it has used.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Limit {
    quota: Option<f64>,
    usage: Option<u64>,
}

/// CPU time so far on the CPUs this process may use.
#[derive(Clone, Debug)]
pub struct Cpu {
    idle: u64,
    total: u64,
    cpus: Vec<u32>,
    own: Limit,
    /// The groups above with a limit, which holds this process too.
    above: BTreeMap<PathBuf, Limit>,
    pub at: Instant,
}

impl Files {
    pub fn new() -> Self {
        Self::below(Path::new("/"))
    }

    fn below(base: &Path) -> Self {
        let read = |name: &str| std::fs::read_to_string(base.join(name)).unwrap_or_default();
        let inside = |p: &str| base.join(p.trim_start_matches('/'));
        let root = inside(&cgroup2_mount(&read("proc/self/mountinfo")).to_string_lossy());
        let own = read("proc/self/cgroup").lines().find_map(|l| {
            let path = l.strip_prefix("0::/")?;
            Some(if path.is_empty() {
                root.clone()
            } else {
                root.join(path)
            })
        });
        Self {
            proc: base.join("proc"),
            root,
            own,
        }
    }

    fn proc(&self, name: &str) -> String {
        std::fs::read_to_string(self.proc.join(name)).unwrap_or_default()
    }

    /// This process's group and those above it, up to the root.
    fn groups(&self) -> impl Iterator<Item = &Path> {
        self.own
            .iter()
            .flat_map(|own| own.ancestors())
            .take_while(|p| p.starts_with(&self.root))
    }

    fn limit(group: &Path) -> Limit {
        let max = read(group, "cpu.max");
        let quota = max.trim().split_once(' ').and_then(|(quota, period)| {
            let period = period.parse::<f64>().ok().filter(|p| *p > 0.0)?;
            Some(quota.parse::<f64>().ok()? / period)
        });
        Limit {
            quota,
            usage: quota.and_then(|_| field(&read(group, "cpu.stat"), "usage_usec")),
        }
    }

    pub fn cpu(&self) -> Option<Cpu> {
        let status = self.proc("self/status");
        let allowed = status
            .lines()
            .find_map(|l| cpu_list(l.strip_prefix("Cpus_allowed_list:")?));
        let (mut idle, mut total, mut cpus) = (0, 0, Vec::new());
        for line in self.proc("stat").lines() {
            let Some((id, times)) = line.strip_prefix("cpu").and_then(|l| l.split_once(' ')) else {
                continue;
            };
            // The first line is the sum of all.
            let Ok(id) = id.parse::<u32>() else {
                continue;
            };
            if allowed.as_ref().is_some_and(|a| !a.contains(&id)) {
                continue;
            }
            // user nice system idle iowait irq softirq steal
            let times: Vec<u64> = times
                .split_ascii_whitespace()
                .take(8)
                .filter_map(|t| t.parse().ok())
                .collect();
            idle += times.iter().skip(3).take(2).sum::<u64>();
            total += times.iter().sum::<u64>();
            cpus.push(id);
        }
        let mut groups = self.groups();
        let own = groups.next().map(Self::limit).unwrap_or_default();
        let above = groups
            .map(|g| (g.to_owned(), Self::limit(g)))
            .filter(|(_, limit)| limit.quota.is_some())
            .collect();
        (!cpus.is_empty()).then(|| Cpu {
            idle,
            total,
            cpus,
            own,
            above,
            at: Instant::now(),
        })
    }

    /// A pressure file: of this process's own group where it has one, since the machine's also
    /// counts groups that stall at limits of their own.
    pub fn pressure(&self, kind: &str) -> String {
        let name = format!("{kind}.pressure");
        let own = self.own.as_deref().map(|g| read(g, &name));
        own.filter(|text| !text.is_empty())
            .or_else(|| {
                // The machine's own also counts threads that wait for I/O with the disk idle.
                (kind == "io")
                    .then(|| read(&self.root, &name))
                    .filter(|text| !text.is_empty())
            })
            .unwrap_or_else(|| self.proc(&format!("pressure/{kind}")))
    }

    /// The machine's pressure file.
    pub fn host_pressure(&self, kind: &str) -> String {
        self.proc(&format!("pressure/{kind}"))
    }

    /// The share of memory still to be had: the smallest among the machine and the groups with a
    /// limit. `None` when it cannot be told.
    pub fn memory_available_share(&self) -> Option<f64> {
        let meminfo = self.proc("meminfo");
        let host = kilobytes(&meminfo, "MemAvailable")
            .zip(kilobytes(&meminfo, "MemTotal").filter(|t| *t > 0))
            .map(|(available, total)| available as f64 / total as f64);
        let mut lowest = host;
        for group in self.groups() {
            let limit = ["memory.high", "memory.max"]
                .iter()
                .filter_map(|name| number(&read(group, name)))
                .min();
            let Some(limit) = limit else {
                continue;
            };
            if limit == 0 {
                return Some(0.0);
            }
            let used = held(group)?;
            let share = limit.saturating_sub(used) as f64 / limit as f64;
            lowest = Some(lowest.map_or(share, |l| l.min(share)));
        }
        lowest
    }

    /// The available and total memory, given the machine's: a group with a limit has no more than
    /// that.
    pub fn memory(&self, available: u64, total: u64) -> (u64, u64) {
        let own = self.own.as_deref();
        let limited = own.and_then(|g| Some((number(&read(g, "memory.max"))?, held(g)?)));
        let Some((max, used)) = limited else {
            return (available, total);
        };
        let total = total.min(max);
        (available.min(max.saturating_sub(used)).min(total), total)
    }
}

fn read(group: &Path, name: &str) -> String {
    std::fs::read_to_string(group.join(name)).unwrap_or_default()
}

/// A group's memory without the page cache the kernel takes back before its limit.
fn held(group: &Path) -> Option<u64> {
    let current = number(&read(group, "memory.current"))?;
    let cache = field(&read(group, "memory.stat"), "inactive_file").unwrap_or(0);
    Some(current.saturating_sub(cache))
}

impl Cpu {
    /// The idle share between two readings of the CPUs alone.
    fn cpus_idle(&self, before: &Cpu) -> Option<f64> {
        let total = self.total.checked_sub(before.total).filter(|t| *t > 0)?;
        let idle = self.idle.checked_sub(before.idle)?;
        (self.cpus == before.cpus).then(|| (idle as f64 / total as f64).min(1.0))
    }

    /// CPUs a group has kept busy between two readings.
    fn used(before: Limit, after: Limit, elapsed: Duration) -> Option<f64> {
        let used = after.usage?.saturating_sub(before.usage?);
        (!elapsed.is_zero()).then(|| used as f64 / elapsed.as_micros() as f64)
    }

    /// The share of CPU time idle since `before`. A group at its limit has none left, however
    /// idle the machine is, so the smallest share counts.
    pub fn idle_since(&self, before: &Cpu) -> Option<f64> {
        let elapsed = self.at.duration_since(before.at);
        let count = self.cpus.len() as f64;
        let under = |earlier: Limit, limit: Limit| {
            let used = Self::used(earlier, limit, elapsed)?;
            Some(1.0 - used / limit.quota?.min(count))
        };
        let groups = self
            .above
            .iter()
            .filter_map(|(path, limit)| under(*before.above.get(path)?, *limit));
        let least = groups
            .chain(under(before.own, self.own))
            .fold(self.cpus_idle(before)?, f64::min);
        Some(least.max(0.0))
    }

    /// The CPUs this process may fill, whole ones.
    pub fn count(&self) -> usize {
        let count = self.cpus.len();
        self.own
            .quota
            .map_or(count, |q| (q.min(count as f64).floor() as usize).max(1))
    }

    /// How busy those CPUs were since `before`.
    pub fn busy_since(&self, before: &Cpu) -> Option<f64> {
        let host = self.cpus_idle(before)?;
        let count = self.cpus.len() as f64;
        let Some(quota) = self.own.quota else {
            return Some(1.0 - host);
        };
        let capacity = quota.min(count);
        let elapsed = self.at.duration_since(before.at);
        // Other work can fill the machine too.
        let idle = Self::used(before.own, self.own, elapsed)
            .map_or(count * host, |used| (capacity - used).min(count * host));
        Some((1.0 - idle / capacity).clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUP: &str = "sys/fs/cgroup/user.slice/ochre.scope";

    /// A machine with four CPUs and a gigabyte, where Ochre runs in `user.slice/ochre.scope`.
    fn machine() -> ochre_testdir::TempDir {
        let dir = ochre_testdir::tempdir().expect("a folder");
        put(
            &dir,
            "proc/self/mountinfo",
            "30 23 0:26 / /sys/fs/cgroup rw,nosuid - cgroup2 cgroup2 rw\n",
        );
        put(&dir, "proc/self/cgroup", "0::/user.slice/ochre.scope\n");
        put(
            &dir,
            "proc/self/status",
            "Name:\tochre\nCpus_allowed_list:\t0-3\n",
        );
        put(
            &dir,
            "proc/meminfo",
            "MemTotal:  1000000 kB\nMemFree: 1 kB\nMemAvailable:  500000 kB\n",
        );
        dir
    }

    fn put(dir: &ochre_testdir::TempDir, name: &str, text: &str) {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        std::fs::write(path, text).expect("written");
    }

    /// `/proc/stat` where each CPU has been busy and idle for this long.
    fn stat(times: &[(u64, u64)]) -> String {
        let lines = times.iter().enumerate();
        let lines =
            lines.map(|(i, (busy, idle))| format!("cpu{i} {busy} 0 0 {idle} 0 0 0 0 0 0\n"));
        format!("cpu  9 9 9 9\n{}intr 5\n", lines.collect::<String>())
    }

    fn later(mut cpu: Cpu, before: &Cpu) -> Cpu {
        cpu.at = before.at + Duration::from_secs(1);
        cpu
    }

    #[test]
    fn lists_and_mounts_parse() {
        assert_eq!(cpu_list("0-2,8\n"), Some(BTreeSet::from([0, 1, 2, 8])));
        assert_eq!(cpu_list("x"), None);
        let hybrid = "1 0 0:1 / /sys/fs/cgroup ro - tmpfs tmpfs ro\n2 1 0:2 / /sys/fs/cgroup/unified rw - cgroup2 cgroup2 rw\n";
        assert_eq!(cgroup2_mount(hybrid), Path::new("/sys/fs/cgroup/unified"));
        assert_eq!(cgroup2_mount(""), Path::new("/sys/fs/cgroup"));
    }

    #[test]
    fn only_the_cpus_ochre_may_use_count() {
        let dir = machine();
        put(&dir, "proc/self/status", "Cpus_allowed_list:\t1\n");
        put(&dir, "proc/stat", &stat(&[(0, 0), (0, 0), (0, 0), (0, 0)]));
        let before = Files::below(dir.path()).cpu().expect("read");
        put(
            &dir,
            "proc/stat",
            &stat(&[(0, 100), (90, 10), (0, 100), (0, 100)]),
        );
        let after = later(Files::below(dir.path()).cpu().expect("read"), &before);
        assert_eq!(after.count(), 1);
        assert_eq!(after.idle_since(&before), Some(0.1));
        assert_eq!(after.busy_since(&before), Some(0.9));
        assert_eq!(before.idle_since(&before), None);
    }

    #[test]
    fn a_group_at_its_cpu_limit_has_nothing_idle() {
        let dir = machine();
        let files = Files::below(dir.path());
        let used = |own: u64, slice: u64, idle: u64| {
            put(&dir, "proc/stat", &stat(&[(0, idle); 4]));
            put(
                &dir,
                &format!("{GROUP}/cpu.stat"),
                &format!("usage_usec {own}\nuser_usec 1\n"),
            );
            put(
                &dir,
                "sys/fs/cgroup/user.slice/cpu.stat",
                &format!("usage_usec {slice}\n"),
            );
            files.cpu().expect("read")
        };
        put(&dir, &format!("{GROUP}/cpu.max"), "200000 100000\n");
        put(&dir, "sys/fs/cgroup/user.slice/cpu.max", "max 100000\n");
        let before = used(0, 0, 0);
        assert_eq!(before.count(), 2);
        let half = later(used(1_000_000, 1_000_000, 100), &before);
        assert_eq!(half.idle_since(&before), Some(0.5));
        assert_eq!(half.busy_since(&before), Some(0.5));
        // A limit further up holds Ochre too.
        put(&dir, "sys/fs/cgroup/user.slice/cpu.max", "100000 100000\n");
        let before = used(0, 0, 0);
        let full = later(used(0, 1_000_000, 100), &before);
        assert_eq!(full.idle_since(&before), Some(0.0));
    }

    #[test]
    fn a_groups_memory_limit_is_all_the_memory_there_is() {
        let dir = machine();
        let files = Files::below(dir.path());
        assert_eq!(files.memory_available_share(), Some(0.5));
        assert_eq!(files.memory(500, 1000), (500, 1000));
        put(&dir, &format!("{GROUP}/memory.max"), "1000\n");
        put(&dir, &format!("{GROUP}/memory.high"), "max\n");
        // Its use cannot be read: nobody can say.
        assert_eq!(files.memory_available_share(), None);
        put(&dir, &format!("{GROUP}/memory.current"), "950\n");
        put(
            &dir,
            &format!("{GROUP}/memory.stat"),
            "anon 700\ninactive_file 200\n",
        );
        assert_eq!(files.memory_available_share(), Some(0.25));
        assert_eq!(files.memory(500, 5000), (250, 1000));
        put(&dir, "sys/fs/cgroup/user.slice/memory.high", "1000\n");
        put(&dir, "sys/fs/cgroup/user.slice/memory.current", "960\n");
        assert_eq!(files.memory_available_share(), Some(0.04));
    }

    #[test]
    fn the_own_groups_pressure_goes_before_the_machines() {
        let dir = machine();
        put(&dir, "proc/pressure/memory", "host");
        put(&dir, "proc/pressure/io", "host");
        let files = Files::below(dir.path());
        assert_eq!(files.pressure("memory"), "host");
        put(&dir, "sys/fs/cgroup/io.pressure", "root");
        assert_eq!(files.pressure("io"), "root");
        put(&dir, &format!("{GROUP}/memory.pressure"), "own");
        assert_eq!(files.pressure("memory"), "own");
        assert_eq!(files.host_pressure("memory"), "host");
    }

    #[test]
    fn this_machine_reads() {
        let files = Files::new();
        assert!(files.cpu().is_some_and(|c| c.count() > 0));
        assert!(
            files
                .memory_available_share()
                .is_some_and(|s| (0.0..=1.0).contains(&s))
        );
    }
}
