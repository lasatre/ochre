//! Whether this session's screen is on, told by Windows' power manager.

use std::ffi::c_void;

use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWERBROADCAST_SETTING, PowerSettingRegisterNotification,
};
use windows::Win32::System::SystemServices::GUID_SESSION_DISPLAY_STATUS;
use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK;

type Tell = Box<dyn Fn(bool) + Send + Sync>;

/// Tells `tell` whether the screen is on: once at the start, then at every change, on a thread of
/// Windows' own. The session's screen and not the console's, which is off during a remote session.
/// It listens until the process ends, so what it needs is never freed.
pub(crate) fn watch(tell: Tell) -> bool {
    let context = Box::into_raw(Box::new(tell));
    let recipient = Box::into_raw(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(changed),
        Context: context.cast(),
    }));
    let mut registration = std::ptr::null_mut::<c_void>();
    // SAFETY: the GUID is static, `registration` a live out-parameter, and `recipient` with its
    // context stay allocated for as long as Windows may call `changed`.
    let registered = unsafe {
        PowerSettingRegisterNotification(
            &GUID_SESSION_DISPLAY_STATUS,
            DEVICE_NOTIFY_CALLBACK,
            HANDLE(recipient.cast()),
            &mut registration,
        )
    };
    if registered == ERROR_SUCCESS {
        return true;
    }
    // SAFETY: both came from `Box::into_raw` above, and a failed registration never calls back.
    unsafe {
        drop(Box::from_raw(recipient));
        drop(Box::from_raw(context));
    }
    false
}

unsafe extern "system" fn changed(context: *const c_void, _: u32, setting: *const c_void) -> u32 {
    if context.is_null() || setting.is_null() {
        return 0;
    }
    // SAFETY: `context` is the leaked `Tell` of `watch`, and `setting` the setting Windows lends
    // for this call; its data is read only when it is the 4 bytes this setting has.
    unsafe {
        let setting = setting.cast::<POWERBROADCAST_SETTING>();
        if (*setting).PowerSetting == GUID_SESSION_DISPLAY_STATUS && (*setting).DataLength == 4 {
            let data = std::ptr::addr_of!((*setting).Data);
            let status = data.cast::<u32>().read_unaligned();
            // 0 is off, 1 on and 2 dimmed.
            (*context.cast::<Tell>())(status != 0);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn it_says_at_once_whether_the_screen_is_on() {
        let (send, told) = mpsc::channel();
        assert!(super::watch(Box::new(move |on| {
            let _ = send.send(on);
        })));
        assert!(told.recv_timeout(Duration::from_secs(10)).is_ok());
    }
}
