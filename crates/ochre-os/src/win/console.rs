//! One console without a window, for the helper programs of an app that has none.
//!
//! A console program started from such an app gets a console of its own, and Windows starts another
//! process for each: a third of the time a short command takes. Programs started while the app is
//! attached to a console use that one.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

use windows::Win32::System::Console::{
    AttachConsole, GetConsoleProcessList, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetStdHandle,
};
use windows::core::BOOL;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Attaches this process to a console without a window. `false` when it could not, or when the
/// process already has one: that is the terminal it was started from, whose Ctrl+C must not reach
/// the helpers.
pub fn share() -> bool {
    static SHARED: OnceLock<bool> = OnceLock::new();
    *SHARED.get_or_init(|| attach().is_some())
}

fn attach() -> Option<()> {
    let mut one = [0u32];
    // SAFETY: the slice is live.
    if unsafe { GetConsoleProcessList(&mut one) } != 0 {
        return None;
    }
    let mut holder = holder()?;
    // It has written, so its console is there.
    let mut byte = [0u8];
    let ready = holder.stdout.as_mut().map(|out| out.read(&mut byte));
    let attached = matches!(ready, Some(Ok(1))) && join(holder.id());
    // The console stays for as long as this process is attached.
    let _ = holder.kill();
    let _ = holder.wait();
    attached.then_some(())
}

/// A program that waits, with a console that has no window.
fn holder() -> Option<Child> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Command::new(std::path::Path::new(&root).join(r"System32\cmd.exe"))
        .args(["/d", "/c", "echo . & pause"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()
}

fn join(process: u32) -> bool {
    // Attaching points these at the console; programs started with what this one has should not
    // notice. A handle that is missing fails to be read, and is left alone.
    let kinds = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    // SAFETY: only reads which handles this process has.
    let before = kinds.map(|kind| unsafe { GetStdHandle(kind) }.unwrap_or_default());
    // SAFETY: the handler is a function without state, and answers for this process only. Without
    // it, a helper that sends Ctrl+C to its console would end this process.
    if unsafe { SetConsoleCtrlHandler(Some(ignore), true) }.is_err() {
        return false;
    }
    // SAFETY: no pointers.
    let attached = unsafe { AttachConsole(process) }.is_ok();
    for (kind, handle) in kinds.into_iter().zip(before) {
        // SAFETY: gives back what was there.
        let _ = unsafe { SetStdHandle(kind, handle) };
    }
    attached
}

unsafe extern "system" fn ignore(_event: u32) -> BOOL {
    true.into()
}
