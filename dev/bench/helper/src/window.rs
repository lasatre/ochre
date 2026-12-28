//! Watches a real window through Windows Graphics Capture and drives it. It shows up on the user's
//! screen, so nothing here runs without `--windows`, and nothing moves the pointer or presses a key
//! without `--real-input`.
//!
//! Input is one JSON object per line, `{"op": ..., "id": ...}`; every command is answered with
//! `{"e": "did", "id": ..., "t": ...}`, where `t` was taken just before Windows was called.

use crate::diff::{self, Tiles};
use crate::{emit, now_ms};
use serde_json::{Value, json};
use std::io::{BufRead as _, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetDC, GetDeviceCaps, ReleaseDC, ScreenToClient, VREFRESH,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface as _};

type Out = Arc<Mutex<dyn Write + Send>>;

/// The largest visible top-level window of a process.
fn find(pid: u32) -> Option<HWND> {
    struct Search {
        pid: u32,
        best: Option<(i64, HWND)>,
    }
    unsafe extern "system" fn each(window: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the Search below, alive during the call.
        let search = unsafe { &mut *(data.0 as *mut Search) };
        let (mut pid, mut r) = (0, RECT::default());
        // SAFETY: queries about a window with live out pointers.
        let shown = unsafe {
            GetWindowThreadProcessId(window, Some(&mut pid));
            pid == search.pid
                && IsWindowVisible(window).as_bool()
                && GetWindowRect(window, &mut r).is_ok()
        };
        let area = i64::from(r.right - r.left) * i64::from(r.bottom - r.top);
        if shown && area > 40_000 && search.best.is_none_or(|(a, _)| area > a) {
            search.best = Some((area, window));
        }
        true.into()
    }
    let mut search = Search { pid, best: None };
    // SAFETY: the callback runs before this returns.
    let _ = unsafe { EnumWindows(Some(each), LPARAM((&raw mut search) as isize)) };
    search.best.map(|b| b.1)
}

fn owner(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: a query with a live out pointer.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

struct Movable<F>(F);

// SAFETY: the Direct3D device is created free-threaded and its context is used only under the handler's
// lock, so it does not matter which pool thread a frame arrives on.
unsafe impl<F> Send for Movable<F> {}

impl<F> Movable<F> {
    fn get(&mut self) -> &mut F {
        &mut self.0
    }
}

struct Capture {
    _pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.session.Close();
    }
}

fn capture(window: HWND, out: Out) -> windows::core::Result<Capture> {
    // SAFETY: COM calls with live out pointers.
    let (device, context) = unsafe {
        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        (device.unwrap(), context.unwrap())
    };
    // SAFETY: as above.
    let winrt: IDirect3DDevice =
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)? }.cast()?;
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    // SAFETY: a live window handle; Windows answers with an error otherwise.
    let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(window)? };
    let mut size = item.Size()?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &winrt,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        3,
        size,
    )?;
    let session = pool.CreateCaptureSession(&item)?;
    let _ = session.SetIsCursorCaptureEnabled(false);
    // The border stays: to go without it Windows asks for permission with a dialog over the whole screen.
    // Windows otherwise hands out at most 60 pictures a second.
    let _ = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000 });
    let mut state: Option<(Tiles, ID3D11Texture2D)> = None;
    let handler = move |pool: windows::core::Ref<Direct3D11CaptureFramePool>,
                        _: windows::core::Ref<windows::core::IInspectable>| {
        let pool = pool.ok()?;
        while let Ok(frame) = pool.TryGetNextFrame() {
            let t = frame.SystemRelativeTime()?.Duration as f64 / 10_000.0;
            let now = frame.ContentSize()?;
            if now != size && now.Width > 0 && now.Height > 0 {
                size = now;
                state = None;
                drop(frame);
                pool.Recreate(&winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, size)?;
                continue;
            }
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            // SAFETY: the texture is copied into one of the same size and format that the CPU may read;
            // the mapped memory is used only until it is unmapped.
            unsafe {
                let texture: ID3D11Texture2D = access.GetInterface()?;
                let mut about = D3D11_TEXTURE2D_DESC::default();
                texture.GetDesc(&mut about);
                let (w, h) = (about.Width as usize, about.Height as usize);
                if state
                    .as_ref()
                    .is_none_or(|(tiles, _)| tiles.size() != (w, h))
                {
                    about.Usage = D3D11_USAGE_STAGING;
                    about.BindFlags = 0;
                    about.MiscFlags = 0;
                    about.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                    let mut copy = None;
                    device.CreateTexture2D(&about, None, Some(&mut copy))?;
                    state = copy.map(|copy| (Tiles::new(w, h), copy));
                    emit(
                        &*out,
                        &json!({"e": "size", "t": t, "w": w, "h": h, "tile": diff::TILE}),
                    );
                }
                let Some((tiles, copy)) = &mut state else {
                    continue;
                };
                context.CopyResource(&*copy, &texture);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context.Map(&*copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let stride = mapped.RowPitch as usize;
                let pixels = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), stride * h);
                let changed = tiles.next(pixels, stride);
                context.Unmap(&*copy, 0);
                emit(&*out, &diff::line(t, &changed));
            }
        }
        Ok(())
    };
    let handler = Mutex::new(Movable(handler));
    pool.FrameArrived(&TypedEventHandler::new(move |pool, args| {
        handler.lock().unwrap_or_else(|e| e.into_inner()).get()(pool, args)
    }))?;
    session.StartCapture()?;
    Ok(Capture {
        _pool: pool,
        session,
    })
}

fn point(x: i32, y: i32) -> LPARAM {
    LPARAM((((y & 0xffff) << 16) | (x & 0xffff)) as isize)
}

/// Posts to the child window under the point, as Windows would for a real click.
fn post_mouse(top: HWND, x: i32, y: i32, wheel: Option<i32>) -> windows::core::Result<()> {
    let at = POINT { x, y };
    // SAFETY: messages without pointers, to a window that may be gone (then an error).
    unsafe {
        let child = ChildWindowFromPointEx(
            top,
            at,
            CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
        );
        let target = if child.is_invalid() { top } else { child };
        let mut screen = at;
        let _ = ClientToScreen(top, &mut screen);
        let mut inner = screen;
        let _ = ScreenToClient(target, &mut inner);
        let here = point(inner.x, inner.y);
        PostMessageW(Some(target), WM_MOUSEMOVE, WPARAM(0), here)?;
        match wheel {
            // Unlike the others, a wheel message carries screen coordinates.
            Some(delta) => PostMessageW(
                Some(target),
                WM_MOUSEWHEEL,
                WPARAM(((delta & 0xffff) << 16) as usize),
                point(screen.x, screen.y),
            ),
            None => {
                PostMessageW(Some(target), WM_LBUTTONDOWN, WPARAM(1), here)?;
                PostMessageW(Some(target), WM_LBUTTONUP, WPARAM(0), here)
            }
        }
    }
}

fn post_key(window: HWND, key: u16) -> windows::core::Result<()> {
    // SAFETY: as in `post_mouse`.
    unsafe {
        let scan = (MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC) << 16) as isize;
        PostMessageW(
            Some(window),
            WM_KEYDOWN,
            WPARAM(key as usize),
            LPARAM(scan | 1),
        )?;
        PostMessageW(
            Some(window),
            WM_KEYUP,
            WPARAM(key as usize),
            LPARAM(scan | 0xC000_0001),
        )
    }
}

/// Finished characters, as an input method posts them; both apps take these as typed text.
fn post_text(window: HWND, text: &str) -> windows::core::Result<()> {
    for unit in text.encode_utf16() {
        // SAFETY: as in `post_mouse`.
        unsafe { PostMessageW(Some(window), WM_CHAR, WPARAM(unit as usize), LPARAM(1)) }?;
    }
    Ok(())
}

fn send(inputs: &[INPUT]) -> Result<(), String> {
    // SAFETY: a slice of initialized structures and their size.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err("Windows refused the input".into())
    }
}

fn key_input(key: u16, up: bool) -> INPUT {
    let flags = if up {
        KEYEVENTF_KEYUP
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(key),
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

struct Driver {
    window: HWND,
    pid: u32,
    real: bool,
}

impl Driver {
    /// Real input goes to whatever is in front, so it is sent only when that is the measured window.
    fn check_front(&self) -> Result<(), String> {
        // SAFETY: a query.
        let front = unsafe { GetForegroundWindow() };
        if owner(front) == self.pid {
            Ok(())
        } else {
            Err("the measured window is not in front; no input sent".into())
        }
    }

    fn act(&self, command: &Value) -> Result<(), String> {
        let number = |name: &str| {
            command[name]
                .as_i64()
                .map(|n| n as i32)
                .ok_or_else(|| format!("no {name}"))
        };
        let real = command["how"] == "real";
        if real && !self.real {
            return Err("real input needs --real-input".into());
        }
        let plain = |r: windows::core::Result<()>| r.map_err(|e| e.to_string());
        let op = command["op"].as_str().unwrap_or_default();
        match op {
            "click" | "wheel" => {
                let (x, y) = (number("x")?, number("y")?);
                let wheel = if op == "wheel" {
                    Some(number("delta")?)
                } else {
                    None
                };
                if !real {
                    return plain(post_mouse(self.window, x, y, wheel));
                }
                self.check_front()?;
                let mut at = POINT { x, y };
                // SAFETY: queries, then moving the pointer the user agreed to lend.
                unsafe {
                    let _ = ClientToScreen(self.window, &mut at);
                    if owner(WindowFromPoint(at)) != self.pid {
                        return Err("another window covers the point; no input sent".into());
                    }
                    SetCursorPos(at.x, at.y).map_err(|e| e.to_string())?;
                }
                match wheel {
                    Some(delta) => send(&[mouse_input(MOUSEEVENTF_WHEEL, 0, 0, delta)]),
                    None => send(&[
                        mouse_input(MOUSEEVENTF_LEFTDOWN, 0, 0, 0),
                        mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0),
                    ]),
                }
            }
            "key" => {
                let key = number("vk")? as u16;
                let held: Vec<u16> = command["with"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|k| Some(k.as_i64()? as u16))
                    .collect();
                if !real {
                    // An app reads Ctrl from the keyboard's state, which a message does not change.
                    return if held.is_empty() {
                        plain(post_key(self.window, key))
                    } else {
                        Err("a shortcut needs real input".into())
                    };
                }
                self.check_front()?;
                let down = held.iter().map(|k| key_input(*k, false));
                let up = held.iter().rev().map(|k| key_input(*k, true));
                send(
                    &down
                        .chain([key_input(key, false), key_input(key, true)])
                        .chain(up)
                        .collect::<Vec<_>>(),
                )
            }
            "text" => {
                let text = command["text"].as_str().ok_or("no text")?;
                if !real {
                    return plain(post_text(self.window, text));
                }
                self.check_front()?;
                let one = |unit: u16, up: KEYBD_EVENT_FLAGS| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE | up,
                            ..Default::default()
                        },
                    },
                };
                send(
                    &text
                        .encode_utf16()
                        .flat_map(|u| [one(u, KEYBD_EVENT_FLAGS(0)), one(u, KEYEVENTF_KEYUP)])
                        .collect::<Vec<_>>(),
                )
            }
            "minimize" | "restore" => {
                let how = if op == "minimize" {
                    SW_MINIMIZE
                } else {
                    SW_RESTORE
                };
                // SAFETY: changes how our measured window is shown.
                let _ = unsafe { ShowWindow(self.window, how) };
                Ok(())
            }
            "front" => {
                // SAFETY: as above.
                let _ = unsafe { SetForegroundWindow(self.window) };
                if self.check_front().is_ok() || !self.real {
                    return self.check_front();
                }
                // Windows may refuse that to a program in the background. Then the window is raised, and a
                // click on its empty title bar brings it to the front as a person would.
                let mut at = POINT { x: 420, y: 3 };
                // SAFETY: moves only our measured window, then the pointer, which `--real-input` allows.
                unsafe {
                    let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                    for order in [HWND_TOPMOST, HWND_NOTOPMOST] {
                        SetWindowPos(self.window, Some(order), 0, 0, 0, 0, keep)
                            .map_err(|e| e.to_string())?;
                    }
                    let _ = ClientToScreen(self.window, &mut at);
                    if owner(WindowFromPoint(at)) != self.pid {
                        return Err("another window covers the title bar; no input sent".into());
                    }
                    SetCursorPos(at.x, at.y).map_err(|e| e.to_string())?;
                }
                send(&[
                    mouse_input(MOUSEEVENTF_LEFTDOWN, 0, 0, 0),
                    mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0),
                ])?;
                std::thread::sleep(Duration::from_millis(300));
                self.check_front()
            }
            // SAFETY: as above; the size is in physical pixels.
            "place" => plain(unsafe {
                SetWindowPos(
                    self.window,
                    None,
                    number("x")?,
                    number("y")?,
                    number("w")?,
                    number("h")?,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            }),
            // SAFETY: asks the window to close, as its X does.
            "close" => {
                plain(unsafe { PostMessageW(Some(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) })
            }
            _ => Err(format!("unknown op {op}")),
        }
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    if !args.iter().any(|a| a == "--windows") {
        return Err("`window` works on a real window on this screen; it needs --windows".into());
    }
    let pid = args
        .iter()
        .position(|a| a == "--pid")
        .and_then(|i| args.get(i + 1)?.parse().ok())
        .ok_or("--pid <process>")?;
    let real = args.iter().any(|a| a == "--real-input");
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    // SAFETY: once, before any window call.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        RoInitialize(RO_INIT_MULTITHREADED).map_err(|e| e.to_string())?;
    }
    let begun = Instant::now();
    let window = loop {
        if let Some(window) = find(pid) {
            break window;
        }
        if begun.elapsed() > Duration::from_secs(60) {
            return Err("no window within 60 s".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let shown = now_ms();
    let mut rect = RECT::default();
    // SAFETY: queries with live out pointers.
    let (dpi, client, hz) = unsafe {
        let _ = GetWindowRect(window, &mut rect);
        let (mut inner, mut origin) = (RECT::default(), POINT::default());
        let _ = GetClientRect(window, &mut inner);
        let _ = ClientToScreen(window, &mut origin);
        let screen = GetDC(None);
        let hz = GetDeviceCaps(Some(screen), VREFRESH);
        ReleaseDC(None, screen);
        (
            GetDpiForWindow(window),
            [origin.x, origin.y, inner.right, inner.bottom],
            hz,
        )
    };
    emit(
        &*out,
        &json!({"e": "window", "t": shown, "hwnd": window.0 as usize, "rect": [rect.left, rect.top, rect.right, rect.bottom], "dpi": dpi, "client": client, "hz": hz}),
    );
    let _capture =
        capture(window, out.clone()).map_err(|e| format!("cannot capture the window: {e}"))?;
    let driver = Driver { window, pid, real };
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(command) = serde_json::from_str::<Value>(&line) else {
            return Err(format!("not a command: {line}"));
        };
        let t = now_ms();
        let result = driver.act(&command);
        emit(
            &*out,
            &json!({"e": "did", "id": command["id"], "t": t, "error": result.err()}),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;

    #[test]
    fn refuses_without_the_switch() {
        assert!(
            run(&["--pid".into(), "1".into()])
                .unwrap_err()
                .contains("--windows")
        );
        let driver = Driver {
            window: HWND::default(),
            pid: 1,
            real: false,
        };
        let refused = driver.act(&json!({"op": "key", "vk": 65, "how": "real"}));
        assert!(refused.unwrap_err().contains("--real-input"));
        let shortcut = driver.act(&json!({"op": "key", "vk": 75, "with": [17]}));
        assert!(shortcut.unwrap_err().contains("real input"));
    }

    /// A message-only window is never shown and cannot take the focus.
    #[test]
    fn posted_input_arrives() {
        // SAFETY: the window belongs to this thread, which also reads its messages.
        unsafe {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                200,
                100,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .unwrap();
            post_mouse(window, 30, 40, None).unwrap();
            post_mouse(window, 30, 40, Some(-120)).unwrap();
            post_key(window, 0x41).unwrap();
            post_text(window, "[é").unwrap();
            let mut got = Vec::new();
            let mut m = MSG::default();
            while PeekMessageW(&mut m, Some(window), 0, 0, PM_REMOVE).as_bool() {
                got.push((m.message, m.wParam.0, m.lParam.0));
            }
            DestroyWindow(window).unwrap();
            let kinds: Vec<u32> = got.iter().map(|g| g.0).collect();
            assert_eq!(
                kinds,
                [
                    WM_MOUSEMOVE,
                    WM_LBUTTONDOWN,
                    WM_LBUTTONUP,
                    WM_MOUSEMOVE,
                    WM_MOUSEWHEEL,
                    WM_KEYDOWN,
                    WM_KEYUP,
                    WM_CHAR,
                    WM_CHAR
                ]
            );
            assert_eq!(got[1].2, (40 << 16) | 30);
            assert_eq!((got[4].1 >> 16) as u16 as i16, -120);
            assert_eq!((got[5].1, got[8].1), (0x41, 0xe9));
        }
    }
}
