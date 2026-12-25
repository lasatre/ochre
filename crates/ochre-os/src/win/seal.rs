//! Windows' data protection (DPAPI) for the current user.

use std::io;

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

fn blob(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len()).map_err(io::Error::other)?,
        // The calls only read it.
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// Copies what a call returned, wipes it and gives its memory back.
fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if out.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: after a call that succeeded `out` describes one block of its own, which nothing
    // else refers to and which is freed once, here.
    unsafe {
        let block = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let bytes = block.to_vec();
        block.fill(0);
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        bytes
    }
}

pub(crate) fn seal(bytes: &[u8], purpose: &[u8]) -> io::Result<Vec<u8>> {
    let (data, purpose) = (blob(bytes)?, blob(purpose)?);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the blobs describe slices that outlive the call, and `out` is a live out-parameter.
    unsafe {
        CryptProtectData(
            &data,
            None,
            Some(&purpose),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    }?;
    Ok(take(out))
}

pub(crate) fn unseal(sealed: &[u8], purpose: &[u8]) -> io::Result<Vec<u8>> {
    let (data, purpose) = (blob(sealed)?, blob(purpose)?);
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `seal`.
    unsafe {
        CryptUnprotectData(
            &data,
            None,
            Some(&purpose),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    }?;
    Ok(take(out))
}
