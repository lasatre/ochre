//! The user's `PATH` in the registry (`HKCU\Environment`), read and written without expanding
//! its `%VARIABLES%`, and the broadcast that tells running programs it changed.

use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, WPARAM};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_VALUE_TYPE,
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};
use windows::core::w;

/// The user's `Path` value as stored, or `None` when there is none.
pub(crate) fn read() -> Option<String> {
    let mut key = HKEY::default();
    // SAFETY: `key` is a live out-parameter and the sub-key name is a static wide string.
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Environment"),
            None,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if opened != ERROR_SUCCESS {
        return None;
    }
    let mut size = 0u32;
    // SAFETY: `key` is open; a null data pointer asks only for the size, written to `size`.
    let sized = unsafe { RegQueryValueExW(key, w!("Path"), None, None, None, Some(&mut size)) };
    let mut text = None;
    if sized == ERROR_SUCCESS && size >= 2 {
        let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
        let mut got = size;
        let mut kind = REG_VALUE_TYPE(0);
        // SAFETY: `buffer` holds `got` bytes and outlives the call; the other pointers are live.
        let read = unsafe {
            RegQueryValueExW(
                key,
                w!("Path"),
                None,
                Some(&mut kind),
                Some(buffer.as_mut_ptr().cast::<u8>()),
                Some(&mut got),
            )
        };
        if read == ERROR_SUCCESS {
            let units = (got as usize / 2).min(buffer.len());
            let end = buffer[..units]
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(units);
            text = Some(String::from_utf16_lossy(&buffer[..end]));
        }
    }
    // SAFETY: `key` was opened above and is closed once.
    let _ = unsafe { RegCloseKey(key) };
    text
}

/// Stores `value` as the user's `Path` (kept expandable) and tells running programs.
pub(crate) fn write(value: &str) -> Result<(), String> {
    let mut key = HKEY::default();
    // SAFETY: `key` is a live out-parameter and the sub-key name is a static wide string.
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Environment"),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if opened != ERROR_SUCCESS {
        return Err(format!(
            "Could not open the user environment ({})",
            opened.0
        ));
    }
    let wide = super::wide(value);
    let bytes: Vec<u8> = wide.iter().flat_map(|c| c.to_le_bytes()).collect();
    // SAFETY: `key` is open for writing and `bytes` holds the NUL-terminated UTF-16 value.
    let set = unsafe { RegSetValueExW(key, w!("Path"), None, REG_EXPAND_SZ, Some(&bytes)) };
    // SAFETY: `key` was opened above and is closed once.
    let _ = unsafe { RegCloseKey(key) };
    if set != ERROR_SUCCESS {
        return Err(format!("Could not write the user PATH ({})", set.0));
    }
    let environment = super::wide("Environment");
    // SAFETY: the string lives through the call; a broadcast with a timeout cannot hang us.
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(environment.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            3000,
            None,
        );
    }
    Ok(())
}
