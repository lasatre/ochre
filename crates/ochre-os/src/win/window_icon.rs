//! A window's own icons (`WM_SETICON`): the small one is the title bar's, the big one the
//! taskbar's and Alt+Tab's.

use super::hwnd;
use crate::Image;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIcon, DestroyIcon, HICON, ICON_BIG, ICON_SMALL, SendMessageW, WM_SETICON,
};

const KINDS: [u32; 2] = [ICON_SMALL, ICON_BIG];

/// An icon made here, destroyed with this.
struct Owned(HICON);

impl Owned {
    fn new(image: &Image) -> Result<Self, String> {
        let pixels = image.width as usize * image.height as usize;
        if !(1..=256).contains(&image.width)
            || !(1..=256).contains(&image.height)
            || image.rgba.len() != pixels * 4
        {
            return Err(format!(
                "{} bytes are no {}x{} icon",
                image.rgba.len(),
                image.width,
                image.height
            ));
        }
        let mut bgra = image.rgba.clone();
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        // Unused with an alpha channel, but Windows reads it: one bit a pixel, rows of whole words.
        let mask = vec![0u8; image.width.div_ceil(16) as usize * 2 * image.height as usize];
        // SAFETY: both buffers hold the rows this size and depth ask for and outlive the call,
        // which copies them.
        unsafe {
            CreateIcon(
                None,
                image.width as i32,
                image.height as i32,
                1,
                32,
                mask.as_ptr(),
                bgra.as_ptr(),
            )
        }
        .map(Self)
        .map_err(|error| error.to_string())
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `CreateIcon` gave this handle, and no window shows it any more.
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

/// See [`crate::WindowIcon`].
pub(crate) struct Icons {
    window: isize,
    /// What the window had before, small and big; its owner frees them.
    before: Option<[isize; 2]>,
    shown: Option<[Owned; 2]>,
}

impl Icons {
    pub(crate) fn new(window: isize) -> Self {
        Self {
            window,
            before: None,
            shown: None,
        }
    }

    /// Gives the window both icons and says which it had.
    fn give(&self, icons: [isize; 2]) -> [isize; 2] {
        std::array::from_fn(|i| {
            // SAFETY: the handles are live icons or null; a window that is gone only makes the
            // message fail.
            unsafe {
                SendMessageW(
                    hwnd(self.window),
                    WM_SETICON,
                    Some(WPARAM(KINDS[i] as usize)),
                    Some(LPARAM(icons[i])),
                )
            }
            .0
        })
    }

    pub(crate) fn show(&mut self, small: &Image, big: &Image) -> Result<(), String> {
        let icons = [Owned::new(small)?, Owned::new(big)?];
        let had = self.give([icons[0].0.0 as isize, icons[1].0.0 as isize]);
        self.before.get_or_insert(had);
        // The last pair goes only now that the window shows the new one.
        self.shown = Some(icons);
        Ok(())
    }
}

impl Drop for Icons {
    fn drop(&mut self) {
        if let Some(before) = self.before {
            self.give(before);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::wide;
    use super::*;
    use windows::Win32::System::Threading::{GR_USEROBJECTS, GetCurrentProcess, GetGuiResources};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_GETICON,
    };
    use windows::core::PCWSTR;

    fn plain(px: u32, rgba: [u8; 4]) -> Image {
        Image {
            width: px,
            height: px,
            rgba: rgba.repeat((px * px) as usize),
        }
    }

    fn shown(window: isize, kind: u32) -> isize {
        // SAFETY: a query to the test's own window.
        unsafe {
            SendMessageW(
                hwnd(window),
                WM_GETICON,
                Some(WPARAM(kind as usize)),
                Some(LPARAM(0)),
            )
        }
        .0
    }

    #[test]
    fn icons_change_come_back_and_are_freed() {
        let class = wide("STATIC");
        // SAFETY: a message-only window of a system class: it is never on the screen.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .expect("a window");
        let id = window.0 as isize;
        let shipped =
            [16, 32].map(|px| Owned::new(&plain(px, [219, 154, 44, 255])).expect("an icon"));
        let theirs = [shipped[0].0.0 as isize, shipped[1].0.0 as isize];
        Icons::new(id).give(theirs);

        // SAFETY: a count of this process's own handles.
        let objects = || unsafe { GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS) };
        let mut icons = Icons::new(id);
        let mut show = |shade: u8| {
            let (small, big) = (plain(16, [shade, 0, 0, 255]), plain(32, [shade, 9, 9, 255]));
            icons.show(&small, &big).expect("shown");
        };
        show(0);
        let now = [shown(id, ICON_SMALL), shown(id, ICON_BIG)];
        assert!(now[0] != 0 && now[1] != 0 && now != theirs);
        let one_pair = objects();
        for shade in 0..200 {
            show(shade);
        }
        // Other tests of this process may hold a few objects of their own meanwhile.
        assert!(objects() < one_pair + 40, "{one_pair} then {}", objects());

        assert!(icons.show(&plain(16, [0; 4]), &plain(300, [0; 4])).is_err());
        drop(icons);
        assert_eq!([shown(id, ICON_SMALL), shown(id, ICON_BIG)], theirs);
        // SAFETY: the test's own window, on its own thread.
        unsafe { DestroyWindow(window) }.expect("destroyed");
    }
}
