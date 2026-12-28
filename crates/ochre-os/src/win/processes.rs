//! Every process of this PC, read without opening any of them.

use std::mem::offset_of;
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
use windows::Win32::Foundation::{CloseHandle, UNICODE_STRING};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;

pub struct Process {
    pub pid: u32,
    pub parent: u32,
    /// Milliseconds since 1970, or 0 when Windows does not say.
    pub start_ms: u64,
    pub name: String,
}

/// From 1601, where Windows starts to count, to 1970.
const EPOCH_MS: i64 = 11_644_473_600_000;

pub fn list() -> Option<Vec<Process>> {
    let mut buffer = vec![0u64; 1 << 17];
    // The list may grow between two calls.
    for _ in 0..5 {
        let bytes = buffer.len() * 8;
        let mut needed = 0;
        // SAFETY: the buffer is `bytes` long and aligned to 8, as the structures need.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buffer.as_mut_ptr().cast(),
                u32::try_from(bytes).ok()?,
                &mut needed,
            )
        };
        if status.is_ok() {
            return Some(rows(&buffer));
        }
        if needed as usize <= bytes {
            return None;
        }
        buffer.resize(needed as usize / 8 + (1 << 14), 0);
    }
    None
}

fn rows(buffer: &[u64]) -> Vec<Process> {
    let mut rows = Vec::with_capacity(400);
    let mut at = buffer.as_ptr().cast::<u8>();
    // SAFETY: Windows filled the buffer with entries linked by `NextEntryOffset`; their names point
    // into the same buffer.
    unsafe {
        loop {
            let p = &*at.cast::<SYSTEM_PROCESS_INFORMATION>();
            // Undocumented but unchanged since Windows Vista: the creation time follows three
            // counters of 8 bytes.
            let created = *at
                .add(offset_of!(SYSTEM_PROCESS_INFORMATION, Reserved1) + 24)
                .cast::<i64>();
            rows.push(Process {
                pid: p.UniqueProcessId.0 as usize as u32,
                parent: p.Reserved2 as usize as u32,
                start_ms: u64::try_from(created / 10_000 - EPOCH_MS).unwrap_or(0),
                name: text(&p.ImageName),
            });
            if p.NextEntryOffset == 0 {
                return rows;
            }
            at = at.add(p.NextEntryOffset as usize);
        }
    }
}

/// The command line of a process. This asks for the right to query it only, never to read its
/// memory, which anti-cheat software flags.
pub fn command_line(pid: u32) -> Option<String> {
    let mut buffer = vec![0u64; 9000];
    // SAFETY: the handle is closed below; the buffer is aligned and its size passed. On success it
    // starts with a UNICODE_STRING that points into it.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let status = NtQueryInformationProcess(
            process,
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            std::ptr::null_mut(),
        );
        let _ = CloseHandle(process);
        status
            .is_ok()
            .then(|| text(&*buffer.as_ptr().cast::<UNICODE_STRING>()))
    }
}

/// # Safety
/// `s` must come from Windows and its buffer must still be there.
unsafe fn text(s: &UNICODE_STRING) -> String {
    if s.Buffer.is_null() {
        return String::new();
    }
    // SAFETY: per the contract above; `Length` is in bytes.
    String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(s.Buffer.0, s.Length as usize / 2)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_listed_with_its_parent_start_and_command_line() {
        let all = list().expect("a list");
        let me = all
            .iter()
            .find(|p| p.pid == std::process::id())
            .expect("this process");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_millis() as u64;
        assert!(me.start_ms <= now && now - me.start_ms < 600_000);
        assert_ne!(me.parent, 0);
        assert!(me.name.ends_with(".exe"));
        let command = command_line(me.pid).expect("a command line");
        assert!(command.contains(me.name.trim_end_matches(".exe")));
    }
}
