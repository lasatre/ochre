//! A window of the test's own, for capture and accessibility checks: never a user's window.

use super::wide;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
    PostThreadMessageW, RegisterClassExW, SW_SHOWNOACTIVATE, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WM_QUIT, WNDCLASSEXW, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::PCWSTR;

unsafe extern "system" fn procedure(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the default procedure handles every message the scratch window gets.
    unsafe { DefWindowProcW(window, msg, wparam, lparam) }
}

/// Scratch windows sit at the same place on the real desktop and tests capture their pixels,
/// so only one may exist at a time.
static DESKTOP: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub struct Scratch {
    pub id: isize,
    _desktop: std::sync::MutexGuard<'static, ()>,
    thread: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Scratch {
    /// A 320x200 window titled `title` with a text label and a button.
    pub fn open(title: &str) -> Scratch {
        let desktop = DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
        let title = wide(title);
        let (tx, rx) = std::sync::mpsc::channel();
        let join = std::thread::spawn(move || {
            // SAFETY: the window and its message loop live on this thread; the handle is sent
            // out as an integer and only used for queries while the loop runs.
            unsafe {
                let instance = GetModuleHandleW(None).unwrap_or_default().into();
                let class = wide("OchreScratchWindow");
                RegisterClassExW(&WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(procedure),
                    hInstance: instance,
                    hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut _),
                    lpszClassName: PCWSTR(class.as_ptr()),
                    ..Default::default()
                });
                let window = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(class.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    120,
                    120,
                    320,
                    200,
                    None,
                    None,
                    Some(instance),
                    None,
                )
                .expect("scratch window");
                let label = wide("hello snapshot");
                let button = wide("Press me");
                let child = |class: &str, text: &[u16], y: i32| {
                    let class = wide(class);
                    CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        PCWSTR(class.as_ptr()),
                        PCWSTR(text.as_ptr()),
                        WS_CHILD | WS_VISIBLE,
                        10,
                        y,
                        150,
                        30,
                        Some(window),
                        None,
                        Some(instance),
                        None,
                    )
                };
                let _ = child("STATIC", &label, 10);
                let _ = child("BUTTON", &button, 60);
                let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
                let _ = tx.send((
                    window.0 as isize,
                    windows::Win32::System::Threading::GetCurrentThreadId(),
                ));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = DestroyWindow(window);
            }
        });
        let (id, thread) = rx.recv().expect("scratch window handle");
        // Let the window paint once.
        std::thread::sleep(std::time::Duration::from_millis(400));
        Scratch {
            id,
            _desktop: desktop,
            thread,
            join: Some(join),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // SAFETY: posts WM_QUIT to the scratch window's own thread.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}
