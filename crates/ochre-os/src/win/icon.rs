//! A program's icon, the way Explorer shows it (`SHGetFileInfoW`), as RGBA pixels.

use crate::Image;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HGDIOBJ, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::PCWSTR;

/// One bitmap's pixels as top-down 32-bit BGRA.
///
/// SAFETY: `bitmap` must be a live bitmap handle.
unsafe fn bits_of(bitmap: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut header = BITMAP::default();
    // SAFETY: `header` is a BITMAP of the size passed, and the handle is live (caller).
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(bitmap.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some((&mut header as *mut BITMAP).cast()),
        )
    };
    if got == 0 || header.bmWidth <= 0 || header.bmHeight <= 0 || header.bmWidth > 512 {
        return None;
    }
    let (width, height) = (header.bmWidth, header.bmHeight);
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = vec![0u8; width as usize * height as usize * 4];
    // SAFETY: `out` holds width * height 32-bit pixels, the size `info` describes; the screen
    // device context is released on every path.
    let rows = unsafe {
        let screen = GetDC(None);
        let rows = GetDIBits(
            screen,
            bitmap,
            0,
            height as u32,
            Some(out.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, screen);
        rows
    };
    (rows == height).then_some((width as u32, height as u32, out))
}

/// One at a time: calls of `SHGetFileInfoW` that overlap find no icon now and then.
static READING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The large icon of the program at `path`, RGBA, top row first.
pub(crate) fn of_file(path: &str) -> Option<Image> {
    let path = path.to_owned();
    let _turn = READING.lock().unwrap_or_else(|e| e.into_inner());
    super::shell::on_shell_thread(move || Ok(read(&path)))
        .ok()
        .flatten()
}

fn read(path: &str) -> Option<Image> {
    let wide = super::wide(path);
    let mut info = SHFILEINFOW::default();
    // SAFETY: `wide` is NUL-terminated and outlives the call, and `info` is a SHFILEINFOW of the
    // size passed. The icon handle it returns is ours to destroy, which happens below.
    let icon = unsafe {
        let ok = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if ok == 0 || info.hIcon.is_invalid() {
            return None;
        }
        info.hIcon
    };
    let image = pixels_of(icon);
    // SAFETY: `icon` came from SHGetFileInfoW above and is not used again.
    unsafe {
        let _ = DestroyIcon(icon);
    }
    image
}

fn pixels_of(icon: HICON) -> Option<Image> {
    let mut parts = ICONINFO::default();
    // SAFETY: `icon` is live; the two bitmaps GetIconInfo hands over are deleted below.
    unsafe { GetIconInfo(icon, &mut parts).ok()? };
    // SAFETY: both handles belong to `parts` and are live until deleted at the end.
    let result = unsafe {
        let color = bits_of(parts.hbmColor);
        let mask = bits_of(parts.hbmMask);
        color.map(|(width, height, mut bgra)| {
            let has_alpha = bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
            // An icon without an alpha channel is cut out by its mask (black is opaque).
            let mask = mask.filter(|(w, h, _)| (*w, *h) == (width, height) && !has_alpha);
            let mut rgba = Vec::with_capacity(bgra.len());
            for (i, px) in bgra.as_chunks_mut::<4>().0.iter().enumerate() {
                let alpha = match (&mask, has_alpha) {
                    (_, true) => px[3],
                    (Some((_, _, bits)), false) => {
                        if bits[i * 4] == 0 {
                            255
                        } else {
                            0
                        }
                    }
                    (None, false) => 255,
                };
                rgba.extend_from_slice(&[px[2], px[1], px[0], alpha]);
            }
            Image {
                width,
                height,
                rgba,
            }
        })
    };
    // SAFETY: the bitmaps are ours and no longer read.
    unsafe {
        if !parts.hbmColor.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(parts.hbmColor.0));
        }
        if !parts.hbmMask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(parts.hbmMask.0));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn icons_read_at_the_same_time_all_come_out() {
        let programs = ["explorer.exe", r"System32\notepad.exe", r"System32\cmd.exe"];
        let readers: Vec<_> = (0..48)
            .map(|i| {
                let path = format!(r"C:\Windows\{}", programs[i % programs.len()]);
                std::thread::spawn(move || (super::of_file(&path).is_some(), path))
            })
            .collect();
        for reader in readers {
            let (found, path) = reader.join().expect("reader");
            assert!(found, "{path}");
        }
    }
}
