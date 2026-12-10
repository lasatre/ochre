//! The low-level keyboard hook behind the modifier-pair shortcut. The hook only watches: it
//! feeds key events to the pure [`PairDetector`](crate::chord::PairDetector) and always passes the
//! event on. It runs on a thread of its own with a message loop, as Windows requires.

use crate::chord::PairDetector;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_UP, MSG,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_QUIT,
};

type Callback = Arc<dyn Fn() + Send + Sync>;

/// What the hook procedure reads: the hook has no user data pointer, so it is global.
struct Active {
    detector: PairDetector,
    on_press: Callback,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

unsafe extern "system" fn procedure(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL with a non-negative code, `lparam` points to a
        // KBDLLHOOKSTRUCT that lives for the duration of this call.
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let injected = key.flags.0 & LLKHF_INJECTED.0 != 0;
        if !injected {
            let down = key.flags.0 & LLKHF_UP.0 == 0;
            let press = ACTIVE.lock().ok().and_then(|mut a| {
                let active = a.as_mut()?;
                active
                    .detector
                    .key(key.vkCode, down)
                    .then(|| active.on_press.clone())
            });
            if let Some(on_press) = press {
                on_press();
            }
        }
    }
    // SAFETY: passes the event on unchanged, as the hook contract asks.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub(crate) struct Hook {
    thread: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

pub(crate) fn start(pair: (u32, u32), on_press: Callback) -> Result<Hook, String> {
    // One hook at a time: the state is global.
    {
        let mut active = ACTIVE
            .lock()
            .map_err(|_| "keyboard hook state is poisoned")?;
        if active.is_some() {
            return Err("A keyboard watch is already running.".into());
        }
        *active = Some(Active {
            detector: PairDetector::new(pair),
            on_press,
        });
    }
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
    let join = std::thread::Builder::new()
        .name("ochre-keyboard-hook".into())
        .spawn(move || {
            // SAFETY: the hook is installed, pumped and removed on this one thread; `procedure`
            // only reads what Windows hands it and the global state behind a mutex.
            unsafe {
                let module = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
                let hook: HHOOK =
                    match SetWindowsHookExW(WH_KEYBOARD_LL, Some(procedure), Some(module), 0) {
                        Ok(h) => h,
                        Err(e) => {
                            let _ =
                                ready_tx.send(Err(format!("Could not watch the keyboard: {e}")));
                            return;
                        }
                    };
                let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
                let _ = UnhookWindowsHookEx(hook);
            }
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv() {
        Ok(Ok(thread)) => Ok(Hook {
            thread,
            join: Some(join),
        }),
        Ok(Err(e)) => {
            clear();
            Err(e)
        }
        Err(_) => {
            clear();
            Err("The keyboard watch did not start.".into())
        }
    }
}

fn clear() {
    if let Ok(mut a) = ACTIVE.lock() {
        *a = None;
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: posts WM_QUIT to the hook's own thread, which ends its message loop.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        clear();
    }
}
