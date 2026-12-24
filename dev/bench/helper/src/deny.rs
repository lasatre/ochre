//! `deny -- <program> ...` runs a program that Windows keeps out of the user's profile.
//!
//! Its token holds the user's account for denials only, so a folder open to that account alone, such as
//! `~/.claude`, answers "access denied" whatever the program tries. A test runs the agent this way: if
//! it works the same, it needs nothing from there.

use std::mem::size_of;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree, SetHandleInformation,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::*;
use windows::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::Threading::*;
use windows::core::{BOOL, PCWSTR, PWSTR, w};

/// # Safety
/// The handles are this process's own; every pointer below outlives the call it is passed to.
unsafe fn start(command: &[String]) -> windows::core::Result<u32> {
    unsafe {
        let mut own = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own)?;
        let mut buffer = [0u64; 32];
        let mut length = 0;
        GetTokenInformation(
            own,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            256,
            &mut length,
        )?;
        let user = (*buffer.as_ptr().cast::<TOKEN_USER>()).User;
        let mut token = HANDLE::default();
        CreateRestrictedToken(
            own,
            DISABLE_MAX_PRIVILEGE,
            Some(&[SID_AND_ATTRIBUTES {
                Sid: user.Sid,
                Attributes: 0,
            }]),
            None,
            None,
            &mut token,
        )?;
        // What the program creates must stay open to itself, although its account no longer counts.
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("D:(A;;GA;;;WD)"),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let (mut present, mut defaulted, mut acl) = (BOOL(0), BOOL(0), std::ptr::null_mut());
        GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted)?;
        let dacl = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
        let length = size_of::<TOKEN_DEFAULT_DACL>() as u32 + u32::from((*acl).AclSize);
        SetTokenInformation(token, TokenDefaultDacl, (&raw const dacl).cast(), length)?;
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));

        let handles = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
            .map(|h| GetStdHandle(h).unwrap_or_default());
        for h in handles {
            let _ = SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT);
        }
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: handles[0],
            hStdOutput: handles[1],
            hStdError: handles[2],
            ..Default::default()
        };
        let line = command
            .iter()
            .map(|a| crate::sample::quote(a))
            .collect::<Vec<_>>()
            .join(" ");
        let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
        let everyone = SECURITY_ATTRIBUTES::default();
        let mut info = PROCESS_INFORMATION::default();
        CreateProcessAsUserW(
            Some(token),
            PCWSTR::null(),
            Some(PWSTR(line.as_mut_ptr())),
            Some(&everyone),
            Some(&everyone),
            true,
            CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &startup,
            &mut info,
        )?;
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1;
        GetExitCodeProcess(info.hProcess, &mut code)?;
        for h in [info.hProcess, info.hThread, token, own] {
            let _ = CloseHandle(h);
        }
        Ok(code)
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let command = args
        .strip_prefix(&["--".to_owned()][..])
        .filter(|c| !c.is_empty())
        .ok_or("deny -- <program> ...")?;
    // SAFETY: see `start`.
    let code =
        unsafe { start(command) }.map_err(|e| format!("could not start {}: {e}", command[0]))?;
    std::process::exit(code as i32);
}
