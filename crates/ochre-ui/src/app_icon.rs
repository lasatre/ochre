//! Ochre's icon in the theme's colors: the window's on the taskbar, in Alt+Tab and in its title
//! bar, or the browser tab's. In Ochre's own theme, or with the setting off, it is the shipped
//! icon. `packaging/make_icon.py` draws the shipped files from the same numbers.

use ochre_wire::settings::Appearance;
use rune::Color;

use crate::app::AppState;
use crate::theme;

type Rgb = [u8; 3];

/// The shipped icon: the mark in manganese on a tile of ochre.
#[cfg(any(target_arch = "wasm32", target_os = "linux", test))]
const SHIPPED: Paint = Paint {
    tile: [0xdb, 0x9a, 0x2c],
    ink: MANGANESE,
};
const MANGANESE: Rgb = [0x15, 0x12, 0x0f];
const LIMESTONE: Rgb = [0xe4, 0xe3, 0xdf];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Paint {
    tile: Rgb,
    ink: Rgb,
}

fn rgb(c: Color) -> Rgb {
    let hex = c.hex();
    std::array::from_fn(|i| u8::from_str_radix(&hex[1 + 2 * i..3 + 2 * i], 16).unwrap_or(0))
}

fn color([r, g, b]: Rgb) -> Color {
    theme::color(&format!("#{r:02x}{g:02x}{b:02x}"))
}

/// The theme's accent as the tile, and on it whichever of the brand's two inks reads better.
/// None is the shipped icon.
fn paint(appearance: &Appearance, system_dark: bool) -> Option<Paint> {
    if !appearance.themed_app_icon {
        return None;
    }
    let accent = theme::icon_accent(appearance, system_dark)?;
    // Limestone where it shows: on a middle tone the dark mark is heavy even with more contrast.
    let light = theme::contrast(color(LIMESTONE), accent) >= 3.0;
    Some(Paint {
        tile: rgb(accent),
        ink: if light { LIMESTONE } else { MANGANESE },
    })
}

/// One cut of the mark: how many threads the left of the O splits into, the nib's width, the
/// channels' width, the skeleton's half axes and the pen's radius.
struct Cut {
    threads: u8,
    nib: f64,
    gap: f64,
    a: f64,
    b: f64,
    pen: f64,
}

/// Fine channels close up at small sizes, so there are three cuts.
fn cut(px: u32) -> Cut {
    let (threads, nib, gap, a, pen) = match px {
        40.. => (3, 39.0, 6.2, 28.0, 1.8),
        24..40 => (2, 33.0, 8.0, 29.0, 1.8),
        _ => (1, 25.0, 0.0, 33.0, 2.6),
    };
    Cut {
        threads,
        nib,
        gap,
        a,
        b: 44.0,
        pen,
    }
}

const NIB_ANGLE: f64 = 30.0;

impl Cut {
    /// Whether the mark covers a point of its own upright space, centred on 0.
    fn covers(&self, x: f64, y: f64) -> bool {
        let half = self.nib / 2.0;
        // How far an ellipse of these half axes reaches from its middle at this height.
        let reach = |a: f64, b: f64| (y.abs() < b).then(|| a * (1.0 - (y / b).powi(2)).sqrt());
        let Some(outer) = reach(self.a + self.pen, self.b + self.pen) else {
            return false;
        };
        if x.abs() > half + outer {
            return false;
        }
        let Some(inner) = reach(self.a - self.pen, self.b - self.pen) else {
            return true;
        };
        if x.abs() < inner - half {
            return false;
        }
        // The channels between the threads, on the left only.
        let channel = self.gap + 2.0 * self.pen;
        let splits = f64::from(self.threads - 1);
        let band = (self.nib - channel * splits) / f64::from(self.threads);
        !(0..self.threads - 1).any(|i| {
            let edge = -half + band + f64::from(i) * (band + channel);
            (edge - inner..edge + channel - outer).contains(&x)
        })
    }
}

/// The icon at `px` pixels, RGBA.
fn render(px: u32, paint: Paint) -> Vec<u8> {
    const STEPS: u32 = 8;
    let cut = cut(px);
    let size = f64::from(px);
    // The tile's inset and corner radius and the mark's longer side, in shares of the icon.
    let (inset, radius, mark) = match px {
        40.. => ((size / 32.0).round() / size, 14.0 / 64.0, 0.72),
        24..40 => (0.0, 0.21, 0.78),
        _ => (0.0, 0.20, 0.82),
    };
    let (sin, cos) = (-NIB_ANGLE).to_radians().sin_cos();
    let (a, b, half) = (cut.a + cut.pen, cut.b + cut.pen, cut.nib / 2.0);
    let wide = half * cos.abs() + (a * cos).hypot(b * sin);
    let tall = half * sin.abs() + (a * sin).hypot(b * cos);
    let scale = mark / (2.0 * wide.max(tall));
    let on_tile = |x: f64, y: f64| {
        let past = |v: f64| ((v - 0.5).abs() - (0.5 - inset - radius)).max(0.0);
        past(x).hypot(past(y)) <= radius
    };
    let mut out = Vec::with_capacity((px * px * 4) as usize);
    for row in 0..px {
        for column in 0..px {
            let (mut tile, mut ink) = (0u32, 0u32);
            for step in 0..STEPS * STEPS {
                let at = |cell: u32, step: u32| {
                    (f64::from(cell) + (f64::from(step) + 0.5) / f64::from(STEPS)) / size
                };
                let (x, y) = (at(column, step % STEPS), at(row, step / STEPS));
                tile += u32::from(on_tile(x, y));
                let (x, y) = ((x - 0.5) / scale, (y - 0.5) / scale);
                ink += u32::from(cut.covers(x * cos + y * sin, y * cos - x * sin));
            }
            let all = STEPS * STEPS;
            let mix = |i: usize| {
                let (under, over) = (u32::from(paint.tile[i]), u32::from(paint.ink[i]));
                ((under * (all - ink) + over * ink + all / 2) / all) as u8
            };
            out.extend([mix(0), mix(1), mix(2), ((tile * 255 + all / 2) / all) as u8]);
        }
    }
    out
}

/// What the window or tab was last given.
#[derive(Default)]
pub(crate) struct AppIcon {
    /// The colors and, for a window, the screen's scale in percent.
    shown: std::cell::Cell<Option<(Option<Paint>, u32)>>,
    #[cfg(target_arch = "wasm32")]
    theme_color: std::cell::Cell<Option<Color>>,
    #[cfg(windows)]
    window: Option<ochre_os::WindowIcon>,
}

impl AppState {
    /// Keeps the icon in step with the theme. Runs in every draw; it does nothing until the
    /// colors or the screen's scale change, and draws the new icon off the UI thread.
    #[cfg(windows)]
    pub(crate) fn sync_app_icon(&self) {
        // A headless run has no window, and nothing to set.
        let scale = crate::browser_ui::main_window().and_then(|w| w.scale());
        let (Some(scale), Some(handle)) = (scale, self.handle.get()) else {
            return;
        };
        let paint = paint(&self.settings.appearance, self.system_dark.get());
        let want = (paint, (scale * 100.0).round() as u32);
        let before = self.app_icon.shown.replace(Some(want));
        // The shortcut may still have the icon of another run.
        if before.is_none_or(|(p, _)| p != paint) {
            self.sync_shortcut_icon(paint);
        }
        // The window opened with the shipped icon.
        if before == Some(want) || (paint.is_none() && before.is_none_or(|(p, _)| p.is_none())) {
            return;
        }
        let handle = handle.clone();
        self.platform.spawn_blocking(Box::new(move || {
            // Windows' small and big icon at this scale.
            let icons = paint.map(|paint| {
                [16.0, 32.0].map(|points: f64| {
                    let px = (points * scale).round().clamp(16.0, 256.0) as u32;
                    ochre_os::Image {
                        width: px,
                        height: px,
                        rgba: render(px, paint),
                    }
                })
            });
            handle.update(move |state, tx| {
                state.on_machine(&None, tx, |state, _| {
                    // A later change has its own icon on the way.
                    if state.app_icon.shown.get() == Some(want) {
                        state.app_icon.apply(icons);
                    }
                })
            });
        }));
    }

    /// Taskbars show the icon of the shortcut or desktop entry while there is one, and the
    /// window's otherwise.
    #[cfg(any(windows, target_os = "linux"))]
    fn sync_shortcut_icon(&self, paint: Option<Paint>) {
        // The shortcuts of the computer the tests run on are not theirs to change.
        if cfg!(test) {
            return;
        }
        use std::sync::atomic::{AtomicU64, Ordering};
        static LATEST: AtomicU64 = AtomicU64::new(0);
        static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let turn = LATEST.fetch_add(1, Ordering::Relaxed) + 1;
        let folder = self.platform.data_dir().join("app-icon");
        self.platform.spawn_blocking(Box::new(move || {
            // Windows reloads every icon after it, so a walk through the themes counts once.
            std::thread::sleep(std::time::Duration::from_secs(1));
            let _writing = WRITING.lock().unwrap_or_else(|broken| broken.into_inner());
            if LATEST.load(Ordering::Relaxed) == turn
                && let Err(error) = give_shortcuts(&folder, paint)
            {
                eprintln!("could not change the shortcut's icon: {error}");
            }
        }));
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn sync_app_icon(&self) {
        let (appearance, dark) = (&self.settings.appearance, self.system_dark.get());
        // What the browser paints around the page: the sidebar's color, which meets its edge.
        let edge = theme::look(appearance, dark).side.bg;
        if self.app_icon.theme_color.replace(Some(edge)) != Some(edge) {
            if let Some(browser) = self.platform.browser() {
                browser.theme_color(&edge.hex()[..7]);
            }
        }
        let want = (paint(appearance, dark), 0);
        let before = self.app_icon.shown.replace(Some(want));
        if before == Some(want) || (want.0.is_none() && before.is_none()) {
            return;
        }
        if let Some(png) = png(64, want.0.unwrap_or(SHIPPED)) {
            use base64::Engine as _;
            let data = base64::engine::general_purpose::STANDARD.encode(png);
            if let Some(browser) = self.platform.browser() {
                browser.icon(&format!("data:image/png;base64,{data}"));
            }
        }
    }

    /// X11 takes another icon while the window is open. Wayland's compositors get one with a new
    /// window only, so there a new theme's icon shows at the next start.
    #[cfg(target_os = "linux")]
    pub(crate) fn sync_app_icon(&self) {
        let want = (
            paint(&self.settings.appearance, self.system_dark.get()),
            0u32,
        );
        let before = self.app_icon.shown.replace(Some(want));
        // The desktop entry may still have the icon of another run.
        if before != Some(want) {
            self.sync_shortcut_icon(want.0);
        }
        // The window opens with the shipped icon.
        if before == Some(want) || (want.0.is_none() && before.is_none()) {
            return;
        }
        let paint = want.0.unwrap_or(SHIPPED);
        let window = crate::browser_ui::main_window()
            .and_then(|w| w.with_raw_handle(crate::native::desktop::x11_window).ok()?);
        if before.is_none() {
            // The first draw comes before the window: it opens with this one.
            set_for_new_windows(paint);
            return;
        }
        self.platform.spawn_blocking(Box::new(move || {
            set_for_new_windows(paint);
            let images = [16, 32, 48, 128].map(|px| (px, render(px, paint)));
            if let Some(window) = window
                && let Err(error) = crate::native::desktop::set_x11_icon(window, &images)
            {
                eprintln!("could not change the window's icon: {error}");
            }
        }));
    }

    #[cfg(not(any(windows, target_os = "linux", target_arch = "wasm32")))]
    pub(crate) fn sync_app_icon(&self) {
        // rune sets a Dock icon before the window opens only.
        let _ = (
            paint(&self.settings.appearance, self.system_dark.get()),
            render as fn(u32, Paint) -> Vec<u8>,
            &self.app_icon.shown,
        );
    }
}

/// Desktops cache icons by path, so each pair of colors is a file of its own, and only the last
/// one stays.
#[cfg(any(windows, target_os = "linux"))]
fn give_shortcuts(folder: &std::path::Path, paint: Option<Paint>) -> Result<(), String> {
    let file = match paint {
        Some(paint) => Some(write_icon(folder, paint).map_err(|error| error.to_string())?),
        None => None,
    };
    ochre_os::set_shortcut_icon(folder, "ochre.ico", file.as_deref())?;
    for old in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let old = old.path();
        if file.as_ref() != Some(&old) && old.extension().is_some_and(|kind| kind == ICON_KIND) {
            let _ = std::fs::remove_file(old);
        }
    }
    Ok(())
}

#[cfg(windows)]
const ICON_KIND: &str = "ico";
#[cfg(target_os = "linux")]
const ICON_KIND: &str = "png";

#[cfg(any(windows, target_os = "linux"))]
fn write_icon(folder: &std::path::Path, paint: Paint) -> std::io::Result<std::path::PathBuf> {
    let hex = |c: Rgb| color(c).hex()[1..7].to_owned();
    let file = folder.join(format!(
        "{}-{}.{ICON_KIND}",
        hex(paint.tile),
        hex(paint.ink)
    ));
    if !file.is_file() {
        std::fs::create_dir_all(folder)?;
        // A half written file must not pass for the icon at the next start.
        let part = file.with_extension("part");
        #[cfg(windows)]
        let bytes = ico(paint).map_err(std::io::Error::other)?;
        #[cfg(target_os = "linux")]
        let bytes = png(256, paint).ok_or_else(|| std::io::Error::other("no picture"))?;
        std::fs::write(&part, bytes)?;
        std::fs::rename(part, &file)?;
    }
    Ok(file)
}

/// An icon file with the sizes of the shipped one.
#[cfg(windows)]
fn ico(paint: Paint) -> image::ImageResult<Vec<u8>> {
    use image::codecs::ico::{IcoEncoder, IcoFrame};
    let frames = [16, 20, 24, 32, 40, 48, 64, 128, 256]
        .map(|px| IcoFrame::as_png(&render(px, paint), px, px, image::ExtendedColorType::Rgba8))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    IcoEncoder::new(&mut out).encode_images(&frames)?;
    Ok(out)
}

#[cfg(windows)]
impl AppIcon {
    fn apply(&mut self, icons: Option<[ochre_os::Image; 2]>) {
        let Some([small, big]) = icons else {
            // Dropping it gives the window its own icon back.
            self.window = None;
            return;
        };
        if self.window.is_none() {
            self.window = crate::browser_ui::main_window()
                .and_then(|w| w.with_raw_handle(ochre_webview::window_id).ok()?)
                .map(ochre_os::WindowIcon::new);
        }
        if let Some(window) = &mut self.window
            && let Err(error) = window.show(&small, &big)
        {
            eprintln!("could not change the window's icon: {error}");
        }
    }
}

#[cfg(target_os = "linux")]
fn set_for_new_windows(paint: Paint) {
    if let Some(png) = png(128, paint)
        && let Err(error) = rune::set_app_icon(png)
    {
        eprintln!("could not set the app's icon: {error}");
    }
}

/// The shipped icon at its largest, for windows whose desktop entry nobody installed.
#[cfg(target_os = "linux")]
pub(crate) fn shipped_png() -> Option<&'static [u8]> {
    let ico: &[u8] = include_bytes!("../../ochre/assets/ochre.ico");
    // Entries of 16 bytes after a 6 byte head; a width of 0 means 256.
    let entry = (0..usize::from(*ico.get(4)?))
        .filter_map(|i| ico.get(6 + 16 * i..22 + 16 * i))
        .find(|entry| entry[0] == 0)?;
    let word = |at: usize| Some(u32::from_le_bytes(entry.get(at..at + 4)?.try_into().ok()?));
    let (len, at) = (word(8)? as usize, word(12)? as usize);
    ico.get(at..at + len)
}

#[cfg(any(target_arch = "wasm32", target_os = "linux"))]
fn png(px: u32, paint: Paint) -> Option<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_raw(px, px, render(px, paint))?
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
#[path = "app_icon_tests.rs"]
mod tests;
