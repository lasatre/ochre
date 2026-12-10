//! The keyboard's physical state.

use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

pub(crate) fn is_down(vk: u32) -> bool {
    // SAFETY: a plain read of the keyboard state for one virtual key; it takes no pointers.
    let state = unsafe { GetAsyncKeyState(vk as i32) };
    // The high bit is set while the key is down.
    (state as u16) & 0x8000 != 0
}
