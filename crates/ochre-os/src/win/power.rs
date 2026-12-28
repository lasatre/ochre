//! Power and lock state, asked of Windows directly.

use ochre_wire::background::Host;
use windows::Win32::System::Power::{
    CallNtPowerInformation, GetSystemPowerStatus, PROCESSOR_POWER_INFORMATION,
    ProcessorInformation, SYSTEM_POWER_STATUS,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_SWITCHDESKTOP, OpenInputDesktop,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

pub fn read() -> Host {
    let mut host = Host::default();
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: writes the structure passed.
    if unsafe { GetSystemPowerStatus(&mut power) }.is_ok() {
        // 0 is battery, 1 is mains, 255 unknown.
        host.on_battery = match power.ACLineStatus {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        };
        host.low_power = Some(power.SystemStatusFlag == 1);
    }
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: the structure carries its size.
    if unsafe { GetLastInputInfo(&mut last) }.as_bool() {
        // SAFETY: no arguments. The count wraps after 49 days, and so does the difference.
        let now = unsafe { GetTickCount() };
        host.idle_secs = Some((now.wrapping_sub(last.dwTime) / 1000).into());
    }
    // A locked session has no input desktop for this process to open.
    // SAFETY: a desktop that opened is closed again.
    host.locked = Some(
        match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_SWITCHDESKTOP) } {
            Ok(desktop) => {
                // SAFETY: opened just now, and used nowhere else.
                let _ = unsafe { CloseDesktop(desktop) };
                false
            }
            Err(_) => true,
        },
    );
    host.speed_limit = speed_limit();
    host
}

/// The processors' power limit against their maximum, in percent.
fn speed_limit() -> Option<u8> {
    let processors = std::thread::available_parallelism().ok()?.get();
    // More than this process may use can exist; Windows refuses a buffer that is too small.
    let mut all = vec![PROCESSOR_POWER_INFORMATION::default(); processors.max(256)];
    // SAFETY: the buffer's size in bytes is passed.
    let status = unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(all.as_mut_ptr().cast()),
            size_of_val(all.as_slice()) as u32,
        )
    };
    let first = all.first().filter(|p| status.is_ok() && p.MaxMhz > 0)?;
    u8::try_from((100 * u64::from(first.MhzLimit) / u64::from(first.MaxMhz)).min(100)).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_answers_every_question() {
        let host = super::read();
        assert!(host.idle_secs.is_some() && host.locked.is_some() && host.low_power.is_some());
        assert!(host.speed_limit.is_some_and(|s| s > 0));
    }
}
