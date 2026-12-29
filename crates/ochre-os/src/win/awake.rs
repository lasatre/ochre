//! Keeps the PC from going to sleep, while its screen may still turn off.

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Power::{
    PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
};
use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};
use windows::core::PWSTR;

/// The PC stays awake for as long as this lives; Windows ends it with the process.
pub struct Awake(HANDLE);

// SAFETY: a power request belongs to the process, not to a thread.
unsafe impl Send for Awake {}

impl Awake {
    /// `why` is what `powercfg /requests` shows.
    pub fn hold(why: &str) -> Result<Self, String> {
        let mut why = super::wide(why);
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(why.as_mut_ptr()),
            },
        };
        // SAFETY: the context and its text live through the call, which copies them.
        let request = unsafe { PowerCreateRequest(&context) }.map_err(|e| e.message())?;
        let held = Self(request);
        // SAFETY: the request was just made.
        unsafe { PowerSetRequest(request, PowerRequestSystemRequired) }.map_err(|e| e.message())?;
        Ok(held)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: the request is this one's, and is not used again.
        unsafe {
            let _ = PowerClearRequest(self.0, PowerRequestSystemRequired);
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_grants_a_hold() {
        super::Awake::hold("Ochre's tests").expect("a hold");
    }
}
