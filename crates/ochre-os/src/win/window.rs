//! The foreground window, its owner, and bringing Ochre's own window forward.

use super::hwnd;
use crate::{Rect, WindowInfo};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GetAncestor,
    GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SW_RESTORE, SetForegroundWindow,
    ShowWindow, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PWSTR};

pub(crate) fn rect_of(id: isize) -> Option<Rect> {
    let mut r = RECT::default();
    // SAFETY: `r` is a valid RECT the call fills; a stale handle only makes it fail.
    unsafe { GetWindowRect(hwnd(id), &mut r).ok()? };
    Some(Rect {
        x: r.left,
        y: r.top,
        width: r.right - r.left,
        height: r.bottom - r.top,
    })
}

fn title_of(window: HWND) -> String {
    let mut buf = [0u16; 1024];
    // SAFETY: the slice is valid for the call; the length returned is within it.
    let n = unsafe { GetWindowTextW(window, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn exe_of(process_id: u32) -> String {
    // SAFETY: plain handle APIs; the handle is closed before returning.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) else {
            return String::new();
        };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(process);
        if ok {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

pub(crate) fn info(window: HWND) -> Option<WindowInfo> {
    let id = window.0 as isize;
    let bounds = rect_of(id)?;
    let mut process_id = 0u32;
    // SAFETY: `process_id` is a valid out parameter.
    unsafe { GetWindowThreadProcessId(window, Some(&mut process_id)) };
    Some(WindowInfo {
        id,
        title: title_of(window),
        process_id,
        exe_path: if process_id == 0 {
            String::new()
        } else {
            exe_of(process_id)
        },
        name: String::new(),
        bounds,
    })
}

pub(crate) fn foreground() -> Option<WindowInfo> {
    // SAFETY: no arguments; the handle is null when no window has focus.
    let window = unsafe { GetForegroundWindow() };
    if window.0.is_null() {
        return None;
    }
    info(window)
}

pub(crate) fn focus_own() {
    struct Search(Option<HWND>);
    unsafe extern "system" fn each(window: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `Search` below, alive for the whole EnumWindows call.
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut pid = 0u32;
        // SAFETY: valid handle from the enumeration and a valid out parameter.
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        // SAFETY: plain queries on a handle from the enumeration.
        let top_level = unsafe {
            pid == GetCurrentProcessId()
                && IsWindowVisible(window).as_bool()
                && GetWindow(window, GW_OWNER).is_ok_and(|o| o.0.is_null())
                && GetAncestor(window, GA_ROOT) == window
                // A popped-out page is a tool window, and always on top: not the main one.
                && GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
        };
        if top_level && !title_of(window).is_empty() {
            search.0 = Some(window);
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut search = Search(None);
    // SAFETY: the callback only reads `search`, which outlives the call.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut search as *mut Search as isize));
    }
    let Some(window) = search.0 else { return };
    // SAFETY: handle APIs on a window of this process. Windows lets a process take the
    // foreground only while it holds the input focus, so the thread shares the foreground
    // thread's input state for the call (no input is sent).
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        let foreground = GetForegroundWindow();
        let theirs = GetWindowThreadProcessId(foreground, None);
        let ours = GetCurrentThreadId();
        let shared =
            theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, true).as_bool();
        let _ = BringWindowToTop(window);
        let _ = SetForegroundWindow(window);
        if shared {
            let _ = AttachThreadInput(ours, theirs, false);
        }
    }
}
