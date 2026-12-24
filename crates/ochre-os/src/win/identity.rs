//! The process's AppUserModelID, which the taskbar groups windows and finds shortcuts by.

use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::PCWSTR;

pub(crate) fn set(app_id: &str) -> Result<(), String> {
    let wide = super::wide(app_id);
    // SAFETY: `wide` is NUL-terminated and outlives the call, which copies it.
    unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(wide.as_ptr())) }
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::GetCurrentProcessExplicitAppUserModelID;

    #[test]
    fn the_process_has_the_name_it_was_given() {
        super::set("lasatre.Ochre.Test").expect("a name Windows takes");
        // SAFETY: the string is Windows' own allocation, read before it is freed.
        let named = unsafe {
            let id = GetCurrentProcessExplicitAppUserModelID().expect("a name");
            let text = id.to_string().expect("UTF-16");
            CoTaskMemFree(Some(id.as_ptr().cast()));
            text
        };
        assert_eq!(named, "lasatre.Ochre.Test");
    }
}
