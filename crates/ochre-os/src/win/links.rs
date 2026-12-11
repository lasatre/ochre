//! How many names (hard links) a file has.

use std::path::Path;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
    OPEN_EXISTING,
};
use windows::core::PCWSTR;

pub(crate) fn hard_link_count(path: &Path) -> Option<u32> {
    let wide = super::wide(&path.to_string_lossy());
    // SAFETY: `wide` is NUL-terminated and outlives the call; the handle is closed below.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `handle` is a valid open handle and `info` is a live out-parameter.
    let read = unsafe { GetFileInformationByHandle(handle, &mut info) };
    // SAFETY: `handle` came from `CreateFileW` above and is closed once.
    let _ = unsafe { CloseHandle(handle) };
    read.ok()?;
    Some(info.nNumberOfLinks)
}
