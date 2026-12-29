//! Starts a program in a job object and follows it and everything it starts.
//!
//! Two sources feed the list: the job's messages, which name even a process that lives 2 ms, and a scan
//! of the machine every `--interval` ms, which also finds a child that left the job. The scan is the cost
//! of this program (about 10 ms with 400 processes), hence once a second and not more. Ended processes
//! are read once more through a handle opened when they were first seen, so their CPU time is exact.
//!
//! Input, one per line: `mark <text>`, `stop`. `stop` or a closed input ends the job.

use crate::process::{Held, Row, Scanner, Switches};
use crate::{emit, now_ms};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead as _, Write};
use std::mem::size_of;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::Win32::System::SystemServices::JOB_OBJECT_MSG_NEW_PROCESS;
use windows::Win32::System::Threading::*;
use windows::core::{PCWSTR, PWSTR, w};

type Out = Arc<Mutex<dyn Write + Send>>;

struct Options {
    interval: Duration,
    every: u32,
    gpu: Option<Duration>,
    /// Folders whose programs belong to the app even without a parent link (a detached server).
    claim: Vec<String>,
    /// The benchmark's own processes: not the app and not an outsider.
    ignore: HashSet<u32>,
    limit: Option<Duration>,
    /// Name other programs on the console above this load, in percent of one core.
    busy: f64,
    command: Vec<String>,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        interval: Duration::from_millis(1000),
        every: 1,
        gpu: None,
        claim: Vec::new(),
        ignore: HashSet::from([std::process::id()]),
        limit: None,
        busy: 50.0,
        command: Vec::new(),
    };
    let mut args = args.iter();
    while let Some(name) = args.next() {
        if name == "--" {
            o.command = args.cloned().collect();
            break;
        }
        let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
        let number = || {
            value
                .parse::<u64>()
                .map_err(|_| format!("{name}: {value} is not a number"))
        };
        match name.as_str() {
            "--interval" => o.interval = Duration::from_millis(number()?.max(20)),
            "--every" => o.every = number()?.max(1) as u32,
            "--gpu" => o.gpu = Some(Duration::from_millis(number()?.max(500))),
            "--claim" => o.claim.push(value.to_lowercase().replace('/', "\\")),
            "--ignore" => {
                o.ignore.insert(number()? as u32);
            }
            "--busy" => o.busy = number()? as f64,
            "--limit" => o.limit = Some(Duration::from_secs(number()?)),
            _ => return Err(format!("unknown option {name}")),
        }
    }
    if o.command.is_empty() {
        return Err("no program after --".into());
    }
    Ok(o)
}

/// A process found by the job's message, read before it can end.
struct Found {
    pid: u32,
    held: Option<Held>,
    parent: u32,
}

enum Message {
    Job(Found),
    Line(String),
    Closed,
}

struct Known {
    created: i64,
    exited: Option<i64>,
    held: Option<Held>,
    switches: Switches,
    cpu: i64,
}

/// The processes that belong to the program, by ID; a reused ID has several entries, oldest first.
#[derive(Default)]
struct Tree(HashMap<u32, Vec<Known>>);

impl Tree {
    /// The tracked process `parent` named when the child was created: it must have started earlier and
    /// not have ended before the child began, otherwise the ID belonged to somebody else by then.
    fn parent(&self, parent: u32, child_created: i64) -> Option<i64> {
        self.0
            .get(&parent)?
            .iter()
            .rev()
            .find(|k| k.created <= child_created && k.exited.is_none_or(|e| e >= child_created))
            .map(|k| k.created)
    }

    fn get(&mut self, pid: u32, created: i64) -> Option<&mut Known> {
        self.0
            .get_mut(&pid)?
            .iter_mut()
            .find(|k| k.created == created)
    }

    fn running(&self) -> HashSet<u32> {
        self.0
            .iter()
            .filter(|(_, k)| k.iter().any(|k| k.exited.is_none()))
            .map(|(pid, _)| *pid)
            .collect()
    }
}

struct Sampler {
    out: Out,
    tree: Tree,
    /// Performance-counter ms at file time zero, to put creation times on the same clock.
    epoch: f64,
    begun: i64,
    known_cpu: i64,
    missed: u32,
}

fn filetime_now() -> i64 {
    // SAFETY: returns a value.
    let f = unsafe { GetSystemTimePreciseAsFileTime() };
    (i64::from(f.dwHighDateTime) << 32) | i64::from(f.dwLowDateTime)
}

fn cpu_ms(units: i64) -> f64 {
    (units as f64 / 10.0).round() / 1000.0
}

impl Sampler {
    fn at(&self, filetime: i64) -> f64 {
        self.epoch + filetime as f64 / 10_000.0
    }

    fn add(&mut self, pid: u32, created: i64, parent: u32, held: Option<Held>, via: &str) {
        let parent_created = self.tree.parent(parent, created);
        let (path, command) = held
            .as_ref()
            .map(|h| (h.path(), h.command_line()))
            .unwrap_or_default();
        emit(
            &*self.out,
            &json!({
                "e": "proc", "t": now_ms(), "pid": pid, "created": created, "at": self.at(created),
                "parent": parent, "parent_created": parent_created, "path": path, "cmd": command, "via": via,
            }),
        );
        let known = Known {
            created,
            exited: None,
            held,
            switches: Switches::default(),
            cpu: 0,
        };
        self.tree.0.entry(pid).or_default().push(known);
    }

    fn found(&mut self, found: Found) {
        let Some((times, held)) = found.held.and_then(|h| Some((h.times()?, h))) else {
            self.missed += 1;
            return;
        };
        if self.tree.get(found.pid, times.created).is_none() {
            self.add(found.pid, times.created, found.parent, Some(held), "job");
        }
    }

    fn scan(&mut self, rows: &[Row], claim: &[String]) {
        // Parents first, so that a chain that appeared between two scans is joined in one go.
        let mut new: Vec<&Row> = rows
            .iter()
            .filter(|r| {
                r.created >= self.begun
                    && r.pid != 0
                    && self
                        .tree
                        .0
                        .get(&r.pid)
                        .is_none_or(|k| k.iter().all(|k| k.created != r.created))
            })
            .collect();
        new.sort_by_key(|r| r.created);
        for row in new {
            if self.tree.parent(row.parent, row.created).is_some() {
                self.add(
                    row.pid,
                    row.created,
                    row.parent,
                    Held::open(row.pid),
                    "parent",
                );
            } else if !claim.is_empty() {
                let held = Held::open(row.pid);
                let path = held
                    .as_ref()
                    .map(|h| h.path().to_lowercase())
                    .unwrap_or_default();
                if claim.iter().any(|folder| path.starts_with(folder.as_str())) {
                    self.add(row.pid, row.created, row.parent, held, "path");
                }
            }
        }
        for row in rows {
            if let Some(known) = self.tree.get(row.pid, row.created) {
                known.switches.add(&row.threads);
                known.cpu = row.cpu;
            }
        }
        let alive: HashSet<(u32, i64)> = rows.iter().map(|r| (r.pid, r.created)).collect();
        let mut ended = Vec::new();
        for (pid, all) in &mut self.tree.0 {
            for k in all
                .iter_mut()
                .filter(|k| k.exited.is_none() && !alive.contains(&(*pid, k.created)))
            {
                let times = k.held.as_ref().and_then(Held::times);
                // A process found by its message after the scan was taken is still running.
                if times.as_ref().is_some_and(|t| t.exited == 0) {
                    continue;
                }
                let code = k.held.take().and_then(|h| h.code());
                let exact = times.is_some();
                let (exited, cpu, ticks) =
                    times.map_or((k.created, k.cpu, k.cpu), |t| (t.exited, t.cpu, t.ticks));
                k.exited = Some(exited);
                self.known_cpu += ticks;
                ended.push((*pid, k.created, exited, cpu, k.switches.total, exact, code));
            }
        }
        for (pid, created, exited, cpu, switches, exact, code) in ended {
            emit(
                &*self.out,
                &json!({
                    "e": "exit", "t": now_ms(), "pid": pid, "created": created, "at": self.at(exited),
                    "cpu_ms": cpu_ms(cpu), "switches": switches, "exact": exact, "code": code,
                }),
            );
        }
    }

    fn sample(&mut self, t: f64, rows: &[Row], outside: f64, scanner: f64) {
        let mut p: Vec<Value> = Vec::new();
        for row in rows {
            if let Some(k) = self.tree.get(row.pid, row.created) {
                p.push(json!([
                    row.pid,
                    row.created,
                    cpu_ms(row.cpu),
                    row.private,
                    k.switches.total
                ]));
            }
        }
        emit(
            &*self.out,
            &json!({"e": "s", "t": t, "p": p, "outside": (outside * 100.0).round() / 100.0, "scanner": (scanner * 100.0).round() / 100.0}),
        );
    }
}

/// CPU used by programs that are neither the app nor the benchmark, in percent of one core.
#[derive(Default)]
struct Outside {
    last: HashMap<(u32, i64), i64>,
    at: Option<Instant>,
    scanner: f64,
}

impl Outside {
    fn measure(
        &mut self,
        rows: &[Row],
        tree: &Tree,
        ignore: &HashSet<u32>,
    ) -> (f64, Vec<(String, f64)>) {
        let ours = tree.running();
        let now = Instant::now();
        let span = self.at.map(|at| (now - at).as_secs_f64());
        let mut by_name: BTreeMap<&str, i64> = BTreeMap::new();
        let mut next = HashMap::with_capacity(rows.len());
        for r in rows
            .iter()
            .filter(|r| r.pid != 0 && !ours.contains(&r.pid) && !ignore.contains(&r.pid))
        {
            if let Some(before) = self.last.get(&(r.pid, r.created)) {
                *by_name.entry(&r.name).or_default() += r.cpu - before;
            }
            next.insert((r.pid, r.created), r.cpu);
        }
        self.last = next;
        self.at = Some(now);
        let Some(span) = span else {
            return (0.0, Vec::new());
        };
        let percent = |units: i64| units as f64 / 1e7 / span * 100.0;
        // Windows' virus scanner works because of what the measured app reads and starts. It is no
        // disturbance from outside and belongs to no app: written down on its own.
        self.scanner = percent(by_name.remove("MsMpEng.exe").unwrap_or(0));
        let total = percent(by_name.values().sum());
        let mut top: Vec<_> = by_name
            .into_iter()
            .map(|(n, u)| (n.to_owned(), percent(u)))
            .collect();
        top.sort_by(|a, b| b.1.total_cmp(&a.1));
        top.truncate(3);
        (total, top)
    }
}

/// Quotes one argument the way the C runtime and Rust split a command line.
pub fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes + 1));
                slashes = 0;
            }
            _ => slashes = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes));
    out.push('"');
    out
}

struct Job {
    handle: HANDLE,
    port: HANDLE,
}

impl Job {
    /// The job ends with this process, so an aborted run leaves nothing behind. Children may leave it,
    /// as they may leave the job Explorer or a terminal starts programs in.
    fn new() -> windows::core::Result<Self> {
        // SAFETY: plain calls with live, correctly sized structures.
        unsafe {
            let handle = CreateJobObjectW(None, PCWSTR::null())?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
            let port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, 1)?;
            let link = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
                CompletionKey: std::ptr::null_mut(),
                CompletionPort: port,
            };
            SetInformationJobObject(
                handle,
                JobObjectAssociateCompletionPortInformation,
                (&raw const link).cast(),
                size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
            )?;
            Ok(Self { handle, port })
        }
    }

    /// Creates the program stopped, puts it in the job, then lets it run. Returns its ID and the time
    /// just before Windows was asked for it.
    fn start(&self, command: &[String]) -> windows::core::Result<(u32, f64)> {
        let line = command
            .iter()
            .map(|a| quote(a))
            .collect::<Vec<_>>()
            .join(" ");
        let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        let asked = now_ms();
        // SAFETY: the command line is mutable and ends with 0; the handles are closed once.
        unsafe {
            CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_SUSPENDED | CREATE_NO_WINDOW,
                None,
                PCWSTR::null(),
                &startup,
                &mut info,
            )?;
            let joined = AssignProcessToJobObject(self.handle, info.hProcess);
            if joined.is_err() {
                let _ = TerminateProcess(info.hProcess, 1);
            } else {
                ResumeThread(info.hThread);
            }
            let _ = CloseHandle(info.hThread);
            let _ = CloseHandle(info.hProcess);
            joined?;
        }
        Ok((info.dwProcessId, asked))
    }

    fn cpu(&self) -> i64 {
        let mut a = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the structure matches the class and its size is passed.
        let read = unsafe {
            QueryInformationJobObject(
                Some(self.handle),
                JobObjectBasicAccountingInformation,
                (&raw mut a).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                None,
            )
        };
        if read.is_err() {
            0
        } else {
            a.TotalUserTime + a.TotalKernelTime
        }
    }
}

fn listen(port: HANDLE, send: mpsc::Sender<Message>) {
    let port = port.0 as usize;
    std::thread::spawn(move || {
        loop {
            let (mut kind, mut key, mut data) = (0u32, 0usize, std::ptr::null_mut());
            // SAFETY: for job messages the "overlapped" pointer is a process ID and never read as one.
            let got = unsafe {
                GetQueuedCompletionStatus(
                    HANDLE(port as *mut _),
                    &mut kind,
                    &mut key,
                    &mut data,
                    u32::MAX,
                )
            };
            if got.is_err() {
                return;
            }
            if kind == JOB_OBJECT_MSG_NEW_PROCESS {
                let pid = data as usize as u32;
                let held = Held::open(pid);
                let parent = held.as_ref().and_then(Held::parent).unwrap_or(0);
                if send
                    .send(Message::Job(Found { pid, held, parent }))
                    .is_err()
                {
                    return;
                }
            }
        }
    });
}

/// GPU memory per process comes from the counters Task Manager shows. Reading them takes a few
/// milliseconds, so it has its own thread and a slower beat.
fn watch_gpu(out: Out, ours: Arc<Mutex<HashSet<u32>>>, every: Duration) {
    std::thread::spawn(move || {
        // SAFETY: the query lives as long as the thread; buffers are sized by the first call of each pair.
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return;
            }
            let mut counters = [PDH_HCOUNTER::default(); 2];
            let names = [
                w!("\\GPU Process Memory(*)\\Dedicated Usage"),
                w!("\\GPU Process Memory(*)\\Shared Usage"),
            ];
            for (counter, name) in counters.iter_mut().zip(names) {
                if PdhAddEnglishCounterW(query, name, 0, counter) != 0 {
                    emit(
                        &*out,
                        &json!({"e": "note", "t": now_ms(), "text": "no GPU memory counters here"}),
                    );
                    return;
                }
            }
            loop {
                std::thread::sleep(every);
                if PdhCollectQueryData(query) != 0 {
                    continue;
                }
                let mut sums: BTreeMap<u32, [i64; 2]> = BTreeMap::new();
                let wanted = ours.lock().map(|o| o.clone()).unwrap_or_default();
                for (i, counter) in counters.iter().enumerate() {
                    let (mut bytes, mut count) = (0, 0);
                    PdhGetFormattedCounterArrayW(
                        *counter,
                        PDH_FMT_LARGE,
                        &mut bytes,
                        &mut count,
                        None,
                    );
                    let mut buffer = vec![0u64; bytes as usize / 8 + 1];
                    let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
                    if PdhGetFormattedCounterArrayW(
                        *counter,
                        PDH_FMT_LARGE,
                        &mut bytes,
                        &mut count,
                        Some(items),
                    ) != 0
                    {
                        continue;
                    }
                    for item in std::slice::from_raw_parts(items, count as usize) {
                        let name = item.szName.to_string().unwrap_or_default();
                        let pid = name
                            .strip_prefix("pid_")
                            .and_then(|n| n.split('_').next()?.parse().ok());
                        if let Some(pid) = pid.filter(|p| wanted.contains(p)) {
                            sums.entry(pid).or_default()[i] += item.FmtValue.Anonymous.largeValue;
                        }
                    }
                }
                let p: Vec<_> = sums
                    .iter()
                    .map(|(pid, [d, s])| json!([pid, d, s]))
                    .collect();
                emit(&*out, &json!({"e": "gpu", "t": now_ms(), "p": p}));
            }
        }
    });
}

pub fn run(args: &[String]) -> Result<(), String> {
    let o = options(args)?;
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    let (send, inbox) = mpsc::channel();
    let job = Job::new().map_err(|e| format!("no job object: {e}"))?;
    listen(job.port, send.clone());
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if send.send(Message::Line(line)).is_err() {
                return;
            }
        }
        let _ = send.send(Message::Closed);
    });
    let mut scanner = Scanner::new();
    let mut outside = Outside::default();
    let begun = filetime_now();
    let mut s = Sampler {
        out: out.clone(),
        tree: Tree::default(),
        epoch: now_ms() - begun as f64 / 10_000.0,
        begun,
        known_cpu: 0,
        missed: 0,
    };
    outside.measure(&scanner.scan(), &s.tree, &o.ignore);
    let (root, asked) = job
        .start(&o.command)
        .map_err(|e| format!("could not start {}: {e}", o.command[0]))?;
    emit(&*out, &json!({"e": "start", "t": asked, "pid": root}));
    let ours = Arc::new(Mutex::new(HashSet::new()));
    if let Some(every) = o.gpu {
        watch_gpu(out.clone(), ours.clone(), every);
    }
    let started = Instant::now();
    let mut next = started + o.interval;
    let (mut scans, mut costs) = (0u32, Vec::new());
    let mut stopping = false;
    while !stopping {
        let mut marked = false;
        match inbox.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Message::Job(found)) => {
                s.found(found);
                continue;
            }
            Ok(Message::Line(line)) => match line.trim().split_once(' ') {
                Some(("mark", text)) => {
                    emit(&*out, &json!({"e": "mark", "t": now_ms(), "text": text}));
                    marked = true;
                }
                _ => stopping = line.trim() == "stop",
            },
            Ok(Message::Closed) => stopping = true,
            Err(_) => next += o.interval,
        }
        // A mark takes a sample of its own, so that a span between two marks is exact.
        let begin = now_ms();
        let rows = scanner.scan();
        s.scan(&rows, &o.claim);
        let beat = scans.is_multiple_of(o.every);
        scans += 1;
        if beat || stopping || marked {
            let (total, top) = outside.measure(&rows, &s.tree, &o.ignore);
            s.sample(begin, &rows, total, outside.scanner);
            if total > o.busy {
                let names: Vec<_> = top.iter().map(|(n, p)| format!("{n} {p:.0} %")).collect();
                eprintln!(
                    "other programs use {total:.0} % of a core: {}",
                    names.join(", ")
                );
            }
            if let Ok(mut ours) = ours.lock() {
                *ours = s.tree.running();
            }
        }
        costs.push(now_ms() - begin);
        stopping |= o.limit.is_some_and(|l| started.elapsed() > l);
        if next < Instant::now() {
            next = Instant::now() + o.interval;
        }
    }
    let job_cpu = job.cpu();
    let running_cpu: i64 = s
        .tree
        .0
        .values()
        .flatten()
        .filter(|k| k.exited.is_none())
        .filter_map(|k| Some(k.held.as_ref()?.times()?.ticks))
        .sum();
    // SAFETY: our own job.
    let _ = unsafe { TerminateJobObject(job.handle, 1) };
    // What left the job is ended only if a parent link proves it is ours; a program known by its folder
    // alone may be the user's.
    std::thread::sleep(Duration::from_millis(300));
    while let Ok(message) = inbox.try_recv() {
        if let Message::Job(found) = message {
            s.found(found);
        }
    }
    s.scan(&scanner.scan(), &[]);
    let left: Vec<u32> = s.tree.running().into_iter().collect();
    let mine = Held::open(std::process::id())
        .and_then(|h| h.times())
        .map_or(0, |t| t.cpu);
    costs.sort_by(f64::total_cmp);
    emit(
        &*out,
        &json!({
            "e": "end", "t": now_ms(), "ran_ms": started.elapsed().as_secs_f64() * 1000.0, "scans": scans,
            "scan_ms": [costs[costs.len() / 2], costs[costs.len() - 1]], "self_cpu_ms": cpu_ms(mine),
            "job_cpu_ms": cpu_ms(job_cpu), "known_cpu_ms": cpu_ms(s.known_cpu + running_cpu), "missed": s.missed,
            "left": left,
        }),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(created: i64, exited: Option<i64>) -> Known {
        Known {
            created,
            exited,
            held: None,
            switches: Switches::default(),
            cpu: 0,
        }
    }

    #[test]
    fn a_parent_counts_only_while_it_lived() {
        let mut tree = Tree::default();
        tree.0
            .insert(7, vec![known(100, Some(200)), known(300, None)]);
        assert_eq!(tree.parent(7, 150), Some(100));
        assert_eq!(
            tree.parent(7, 250),
            None,
            "the ID was free or somebody else's then"
        );
        assert_eq!(tree.parent(7, 350), Some(300));
        assert_eq!(tree.parent(7, 50), None, "started before both");
        assert_eq!(tree.parent(8, 150), None);
    }

    #[test]
    fn switches_of_ended_threads_stay_counted() {
        let mut s = Switches::default();
        s.add(&[(1, 10, 5), (2, 10, 3)]);
        s.add(&[(1, 10, 9)]);
        // Thread 2's ID comes back as another thread.
        s.add(&[(1, 10, 9), (2, 40, 2)]);
        assert_eq!(s.total, 14);
    }

    #[test]
    fn arguments_survive_the_command_line() {
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote(""), "\"\"");
    }
}
