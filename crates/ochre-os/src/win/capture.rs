//! A window's pixels, through `PrintWindow` with full content (it renders the window itself, so
//! windows partly covered or on another monitor still come out whole).

use super::hwnd;
use crate::Image;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, GetDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};

/// `PW_RENDERFULLCONTENT`: windows drawn by DirectComposition (Chromium, UWP) print their content.
const PW_RENDERFULLCONTENT: u32 = 2;

pub(crate) fn capture(id: isize) -> Option<Image> {
    let bounds = super::window::rect_of(id)?;
    let (width, height) = (bounds.width, bounds.height);
    if width <= 0 || height <= 0 || width > 16_384 || height > 16_384 {
        return None;
    }
    let window = hwnd(id);
    // SAFETY: a memory device context and a 32-bit top-down DIB section of the window's size
    // are created, drawn into by PrintWindow, read while still selected, and released in every
    // path. The bits pointer stays valid until the bitmap is deleted.
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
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
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let result = match bitmap {
            Ok(bitmap) if !bits.is_null() => {
                let previous = SelectObject(memory, HGDIOBJ(bitmap.0));
                let printed = PrintWindow(window, memory, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT));
                let _ = GdiFlush();
                let image = printed.as_bool().then(|| {
                    let len = width as usize * height as usize * 4;
                    let bgra = std::slice::from_raw_parts(bits as *const u8, len);
                    let mut rgba = Vec::with_capacity(len);
                    for px in bgra.as_chunks::<4>().0 {
                        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                    }
                    Image {
                        width: width as u32,
                        height: height as u32,
                        rgba,
                    }
                });
                SelectObject(memory, previous);
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                image
            }
            _ => None,
        };
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        result
    }
}
