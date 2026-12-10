//! Reads `HKLM\<subkey>` in the 64-bit view through the `winreg` crate's safe API, with no
//! `reg.exe` (blocked registry tools do not matter, as in T3's own reader).

use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, REG_DWORD, REG_SZ};

use super::source::{RegistryData, RegistryKey, RegistryValue};

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PATH_NOT_FOUND: i32 = 3;

pub(super) fn read_machine_key(subkey: &str) -> Result<Option<RegistryKey>, String> {
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let key = match hklm.open_subkey_with_flags(subkey, KEY_READ | KEY_WOW64_64KEY) {
        Ok(key) => key,
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(describe(&e)),
    };
    let mut values = Vec::new();
    for entry in key.enum_values() {
        let (name, raw) = entry.map_err(|e| describe(&e))?;
        let data = match raw.vtype {
            REG_SZ => {
                let (pairs, _) = raw.bytes.as_chunks::<2>();
                let units: Vec<u16> = pairs.iter().map(|c| u16::from_le_bytes(*c)).collect();
                RegistryData::Sz(
                    String::from_utf16_lossy(&units)
                        .trim_end_matches('\0')
                        .to_owned(),
                )
            }
            REG_DWORD if raw.bytes.len() == 4 => RegistryData::Dword(u32::from_le_bytes([
                raw.bytes[0],
                raw.bytes[1],
                raw.bytes[2],
                raw.bytes[3],
            ])),
            _ => RegistryData::Other,
        };
        values.push(RegistryValue { name, data });
    }
    let mut subkeys = Vec::new();
    for name in key.enum_keys() {
        subkeys.push(name.map_err(|e| describe(&e))?);
    }
    Ok(Some(RegistryKey { values, subkeys }))
}

fn describe(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(code) => format!("Windows error {code}"),
        None => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn reads_a_real_machine_key_without_writing_and_reports_a_missing_one() {
        let key = read_machine_key(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
            .unwrap()
            .expect("the Windows version key exists");
        assert!(key.values.iter().any(|v| {
            v.name == "ProductName" && matches!(&v.data, RegistryData::Sz(s) if !s.is_empty())
        }));
        assert!(
            read_machine_key(r"SOFTWARE\Policies\Ochre\DoesNotExist-7f3a")
                .unwrap()
                .is_none()
        );
    }
}
