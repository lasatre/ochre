//! The computer's name, maker and role.

use ochre_wire::machine::MachineKind;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Power::{
    POWER_PLATFORM_ROLE_V2, PlatformRoleDesktop, PlatformRoleEnterpriseServer, PlatformRoleMobile,
    PlatformRolePerformanceServer, PlatformRoleSOHOServer, PlatformRoleSlate,
    PlatformRoleWorkstation, PowerDeterminePlatformRoleEx,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW,
};
use windows::core::{PCWSTR, PWSTR, w};

/// The name without the domain the computer may be in.
pub(crate) fn name() -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut size = buffer.len() as u32;
    // SAFETY: `buffer` holds `size` characters and both outlive the call.
    unsafe {
        GetComputerNameExW(
            ComputerNamePhysicalDnsHostname,
            Some(PWSTR(buffer.as_mut_ptr())),
            &mut size,
        )
    }
    .ok()?;
    Some(String::from_utf16_lossy(buffer.get(..size as usize)?))
}

/// The maker and the product as the firmware names them; empty when it does not.
pub(crate) fn product() -> (String, String) {
    (
        firmware(w!("SystemManufacturer")),
        firmware(w!("SystemProductName")),
    )
}

fn firmware(value: PCWSTR) -> String {
    let mut buffer = [0u16; 256];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: `buffer` holds `size` bytes, the names are static, and all outlive the call.
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"HARDWARE\DESCRIPTION\System\BIOS"),
            value,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if read != ERROR_SUCCESS {
        return String::new();
    }
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// What the maker says the computer is for.
pub(crate) fn role() -> Option<MachineKind> {
    // SAFETY: it takes no memory.
    let role = unsafe { PowerDeterminePlatformRoleEx(POWER_PLATFORM_ROLE_V2) };
    Some(match role {
        r if r == PlatformRoleMobile || r == PlatformRoleSlate => MachineKind::Laptop,
        r if r == PlatformRoleDesktop || r == PlatformRoleWorkstation => MachineKind::Desktop,
        r if r == PlatformRoleEnterpriseServer
            || r == PlatformRoleSOHOServer
            || r == PlatformRolePerformanceServer =>
        {
            MachineKind::Server
        }
        _ => return None,
    })
}
