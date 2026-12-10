//! The capture flash: a click-through, topmost white layer over the captured window that fades
//! out in about a quarter of a second. It never takes focus or input.

use crate::Rect;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetStockObject, HBRUSH, WHITE_BRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LWA_ALPHA, RegisterClassExW, SW_SHOWNOACTIVATE,
    SetLayeredWindowAttributes, ShowWindow, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::PCWSTR;

unsafe extern "system" fn procedure(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the default procedure handles every message this window gets.
    unsafe { DefWindowProcW(window, msg, wparam, lparam) }
}

const START_ALPHA: u8 = 110;
const STEPS: u8 = 14;

pub(crate) fn flash(bounds: Rect) {
    if bounds.width <= 0 || bounds.height <= 0 {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("ochre-capture-flash".into())
        .spawn(move || run(bounds));
}

fn run(bounds: Rect) {
    let class = super::wide("OchreCaptureFlash");
    // SAFETY: a window of a class registered here is created, faded with layered-window alpha
    // and destroyed on this thread; no pointers outlive the calls that take them.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let instance = module.into();
        let class_info = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        // A second registration fails harmlessly: the class is already there.
        RegisterClassExW(&class_info);
        let Ok(window) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            None,
            None,
            Some(instance),
            None,
        ) else {
            return;
        };
        let _ = SetLayeredWindowAttributes(window, Default::default(), START_ALPHA, LWA_ALPHA);
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        for step in 1..=STEPS {
            std::thread::sleep(std::time::Duration::from_millis(18));
            let alpha = START_ALPHA as u32 * (STEPS - step) as u32 / STEPS as u32;
            let _ = SetLayeredWindowAttributes(window, Default::default(), alpha as u8, LWA_ALPHA);
        }
        let _ = DestroyWindow(window);
    }
}
