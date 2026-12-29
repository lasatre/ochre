//! What Windows says about processes.

use std::collections::HashMap;
use std::mem::{offset_of, size_of};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, UNICODE_STRING};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_BASIC_INFORMATION,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::System::WindowsProgramming::{
    QueryProcessCycleTime, SYSTEM_PROCESS_INFORMATION, SYSTEM_THREAD_INFORMATION,
};
use windows::core::PWSTR;

/// One process in a scan. Times are 100 ns units; `created` with `pid` names a process for good.
#[derive(Clone, Default)]
pub struct Row {
    pub pid: u32,
    pub parent: u32,
    pub created: i64,
    /// From processor cycles, not from Windows' CPU times: see [`units`].
    pub cpu: i64,
    pub private: u64,
    pub name: String,
    /// Thread ID, its creation time and its context switches so far.
    pub threads: Vec<(u32, i64, u32)>,
}

pub struct Scanner {
    buffer: Vec<u64>,
}

impl Scanner {
    pub fn new() -> Self {
        units(0); // measured here, before anything is timed
        Self {
            buffer: vec![0; 1 << 17],
        }
    }

    /// Every process of the machine, read in one system call.
    pub fn scan(&mut self) -> Vec<Row> {
        loop {
            let bytes = self.buffer.len() * 8;
            let mut needed = 0;
            // SAFETY: the buffer is `bytes` long and aligned to 8, as the structures need.
            let status = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    self.buffer.as_mut_ptr().cast(),
                    bytes as u32,
                    &mut needed,
                )
            };
            if status.is_ok() {
                break;
            }
            assert!((needed as usize) > bytes, "process list: {status:?}");
            self.buffer.resize(needed as usize / 8 + (1 << 14), 0);
        }
        let mut rows = Vec::with_capacity(400);
        let mut at = self.buffer.as_ptr().cast::<u8>();
        // SAFETY: Windows filled the buffer with entries linked by `NextEntryOffset`, each followed by
        // its `NumberOfThreads` thread entries; the names point into the same buffer.
        unsafe {
            loop {
                let p = &*at.cast::<SYSTEM_PROCESS_INFORMATION>();
                // The documented structure hides these: private working set, faults, cycles, then
                // creation, user and kernel time.
                let times = at
                    .add(offset_of!(SYSTEM_PROCESS_INFORMATION, Reserved1) + 24)
                    .cast::<i64>();
                let threads = at
                    .add(size_of::<SYSTEM_PROCESS_INFORMATION>())
                    .cast::<SYSTEM_THREAD_INFORMATION>();
                rows.push(Row {
                    pid: p.UniqueProcessId.0 as usize as u32,
                    parent: p.Reserved2 as usize as u32,
                    created: *times,
                    cpu: units(*times.sub(1).cast::<u64>()),
                    private: p.PagefileUsage as u64,
                    name: unicode(&p.ImageName),
                    threads: (0..p.NumberOfThreads as usize)
                        .map(|i| {
                            let t = &*threads.add(i);
                            (
                                t.ClientId.UniqueThread.0 as usize as u32,
                                t.Reserved1[2],
                                t.Reserved3,
                            )
                        })
                        .collect(),
                });
                if p.NextEntryOffset == 0 {
                    return rows;
                }
                at = at.add(p.NextEntryOffset as usize);
            }
        }
    }
}

unsafe fn unicode(s: &UNICODE_STRING) -> String {
    if s.Buffer.is_null() {
        return String::new();
    }
    // SAFETY: the caller got `s` from Windows; `Length` is in bytes.
    String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(s.Buffer.0, s.Length as usize / 2)
    })
}

/// An open process: its counters stay readable after it ended.
pub struct Held(HANDLE);

// SAFETY: a process handle may be used from any thread.
unsafe impl Send for Held {}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: we opened it and nobody else closes it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Processor cycles as 100 ns of CPU time.
///
/// Windows' own CPU times grow by a whole clock tick (15.6 ms) for whatever runs when the clock
/// ticks. A program at rest is woken by timers, so just then: 0.5 ms of work reads as 15.6 ms, or as
/// nothing. The cycle count grows only while the program runs.
fn units(cycles: u64) -> i64 {
    static RATE: OnceLock<f64> = OnceLock::new();
    let rate = RATE.get_or_init(|| {
        // SAFETY: reads a counter every x86-64 processor has.
        let stamp = || unsafe { std::arch::x86_64::_rdtsc() };
        let (begin, first) = (Instant::now(), stamp());
        std::thread::sleep(Duration::from_millis(200));
        let cycles = stamp() - first;
        cycles as f64 / (begin.elapsed().as_secs_f64() * 1e7)
    });
    (cycles as f64 / rate) as i64
}

/// Creation, exit (0 while it runs) and CPU time, in 100 ns units.
pub struct Times {
    pub created: i64,
    pub exited: i64,
    pub cpu: i64,
    /// CPU time as Windows counts it, to compare with the job's.
    pub ticks: i64,
}

impl Held {
    pub fn open(pid: u32) -> Option<Self> {
        // SAFETY: a plain query; the right does not allow changing the process.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .ok()
            .map(Self)
    }

    pub fn times(&self) -> Option<Times> {
        let ft = |f: FILETIME| (i64::from(f.dwHighDateTime) << 32) | i64::from(f.dwLowDateTime);
        let mut t = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut t;
        // SAFETY: four out pointers to live structures.
        unsafe { GetProcessTimes(self.0, created, exited, kernel, user) }.ok()?;
        let mut cycles = 0;
        // SAFETY: writes one u64.
        unsafe { QueryProcessCycleTime(self.0, &mut cycles) }.ok()?;
        Some(Times {
            created: ft(t[0]),
            exited: ft(t[1]),
            cpu: units(cycles),
            ticks: ft(t[2]) + ft(t[3]),
        })
    }

    /// The exit code; meaningless while the process runs.
    pub fn code(&self) -> Option<u32> {
        let mut code = 0;
        // SAFETY: writes one u32.
        unsafe { GetExitCodeProcess(self.0, &mut code) }.ok()?;
        Some(code)
    }

    pub fn parent(&self) -> Option<u32> {
        let mut info = PROCESS_BASIC_INFORMATION::default();
        // SAFETY: the structure and its size match the class asked for.
        let status = unsafe {
            NtQueryInformationProcess(
                self.0,
                ProcessBasicInformation,
                (&raw mut info).cast(),
                size_of::<PROCESS_BASIC_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        status
            .is_ok()
            .then_some(info.InheritedFromUniqueProcessId as u32)
    }

    pub fn path(&self) -> String {
        let mut text = vec![0u16; 1024];
        let mut length = text.len() as u32;
        // SAFETY: the buffer holds `length` characters.
        let read = unsafe {
            QueryFullProcessImageNameW(
                self.0,
                PROCESS_NAME_WIN32,
                PWSTR(text.as_mut_ptr()),
                &mut length,
            )
        };
        if read.is_err() {
            String::new()
        } else {
            String::from_utf16_lossy(&text[..length as usize])
        }
    }

    pub fn command_line(&self) -> String {
        let mut buffer = vec![0u64; 9000];
        // SAFETY: the buffer is aligned and its size passed; on success it starts with a UNICODE_STRING
        // that points into it.
        unsafe {
            let status = NtQueryInformationProcess(
                self.0,
                ProcessCommandLineInformation,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                std::ptr::null_mut(),
            );
            if status.is_ok() {
                unicode(&*buffer.as_ptr().cast::<UNICODE_STRING>())
            } else {
                String::new()
            }
        }
    }
}

/// Context switches of a process over its life. A thread takes its count with it when it ends, so the
/// growth is added up scan by scan.
#[derive(Default)]
pub struct Switches {
    seen: HashMap<(u32, i64), u32>,
    pub total: u64,
}

impl Switches {
    pub fn add(&mut self, threads: &[(u32, i64, u32)]) {
        let mut next = HashMap::with_capacity(threads.len());
        for &(id, created, count) in threads {
            let before = self.seen.get(&(id, created)).copied().unwrap_or(0);
            self.total += u64::from(count.wrapping_sub(before));
            next.insert((id, created), count);
        }
        self.seen = next;
    }
}
