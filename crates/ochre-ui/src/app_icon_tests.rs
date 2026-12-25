use super::*;

fn paint_of(id: &str, dark: bool) -> Option<Paint> {
    let appearance = Appearance {
        light_theme: id.into(),
        dark_theme: id.into(),
        ..Appearance::default()
    };
    paint(&appearance, dark)
}

fn has(rgba: &[u8], color: Rgb) -> usize {
    let pixels = rgba.as_chunks::<4>().0;
    pixels
        .iter()
        .filter(|p| p[..3] == color && p[3] == 255)
        .count()
}

#[test]
fn it_is_the_shipped_icon_pixel_for_pixel() {
    let ico = include_bytes!("../../ochre/assets/ochre.ico");
    let word = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().expect("four bytes"));
    let count = usize::from(ico[4]);
    assert_eq!(count, 9);
    for entry in (0..count).map(|i| 6 + 16 * i) {
        let px = if ico[entry] == 0 {
            256
        } else {
            u32::from(ico[entry])
        };
        let (len, at) = (word(entry + 8) as usize, word(entry + 12) as usize);
        let shipped = image::load_from_memory(&ico[at..at + len])
            .expect("a PNG frame")
            .into_rgba8();
        assert_eq!(shipped.dimensions(), (px, px));
        // The files' rasteriser rounds each edge to its own eighths, so edges may differ a little.
        let ours = render(px, SHIPPED);
        let off: u64 = std::iter::zip(shipped.as_raw(), &ours)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        let mean = off as f64 / ours.len() as f64;
        assert!(mean < 3.5, "{px} px: {mean} off on average");
    }
}

#[test]
fn the_cut_follows_the_size() {
    let threads: Vec<u8> = [16, 20, 23, 24, 32, 39, 40, 48, 256]
        .map(|px| cut(px).threads)
        .to_vec();
    assert_eq!(threads, [1, 1, 1, 2, 2, 2, 3, 3, 3]);
    // Counted in the drawing: runs of ink left of the middle, along the nib's angle.
    for (px, wanted) in [(20, 1), (32, 2), (64, 3)] {
        let size = f64::from(px);
        let cut = cut(px);
        let runs = (0..400)
            .map(|i| cut.covers(-60.0 + 60.0 * f64::from(i) / 400.0, 0.0))
            .fold((0, false), |(n, was), on| (n + i32::from(on && !was), on))
            .0;
        assert_eq!(runs, wanted, "{size} px");
    }
}

#[test]
fn every_theme_paints_its_accent_with_ink_that_shows() {
    for t in theme::themes().iter().filter(|t| t.id != "default") {
        for (dark, roles) in [(false, &t.light), (true, &t.dark)] {
            let paint = paint_of(&t.id, dark).expect("its own colors");
            assert_eq!(paint.tile, rgb(roles.get("accent")), "{} {dark}", t.id);
            let reads = theme::contrast(color(paint.tile), color(paint.ink));
            assert!(reads >= 3.0, "{} {dark}: {reads}", t.id);
            for px in [16, 20, 24, 28, 32, 40, 48, 64] {
                let rgba = render(px, paint);
                assert_eq!(rgba.len(), (px * px * 4) as usize);
                assert!(has(&rgba, paint.tile) > 20, "{} at {px}: no accent", t.id);
                assert!(has(&rgba, paint.ink) > 5, "{} at {px}: no mark", t.id);
                assert_eq!(rgba[3], render(px, SHIPPED)[3], "the same corners");
            }
        }
    }
}

#[test]
fn ochres_own_theme_and_the_setting_off_keep_the_shipped_icon() {
    assert_eq!(paint_of("default", false), None);
    assert_eq!(paint_of("default", true), None);
    assert_eq!(paint_of("a-theme-that-is-gone", true), None);
    let mut appearance = Appearance {
        dark_theme: "ocean".into(),
        ..Appearance::default()
    };
    assert!(paint(&appearance, true).is_some());
    assert_eq!(paint(&appearance, false), None);
    appearance.themed_app_icon = false;
    assert_eq!(paint(&appearance, true), None);
}

/// Writes every theme's icon, on a light and a dark taskbar, to the file `OCHRE_ICON_SHEET` names.
#[test]
fn icon_sheet() {
    let Some(target) = std::env::var_os("OCHRE_ICON_SHEET") else {
        return;
    };
    const SIZES: [u32; 5] = [16, 24, 32, 48, 128];
    let mut sheet = image::RgbaImage::new(2 * 340, 14 * 140);
    let mut row = 0;
    for t in theme::themes().iter() {
        for dark in [false, true] {
            let paint = paint_of(&t.id, dark).unwrap_or(SHIPPED);
            for (strip, back) in [[0xee, 0xee, 0xee, 255], [0x1c, 0x1c, 0x1c, 255]]
                .into_iter()
                .enumerate()
            {
                let left = strip as u32 * 340;
                for (x, y) in (0..340).flat_map(|x| (0..140).map(move |y| (x, y))) {
                    sheet.put_pixel(left + x, row * 140 + y, image::Rgba(back));
                }
                let mut x = left + 12;
                for px in SIZES {
                    let icon = image::RgbaImage::from_raw(px, px, render(px, paint)).expect("icon");
                    let y = i64::from(row * 140 + (140 - px) / 2);
                    image::imageops::overlay(&mut sheet, &icon, i64::from(x), y);
                    x += px + 16;
                }
            }
            row += 1;
        }
    }
    sheet.save(target).expect("written");
}

#[cfg(target_os = "linux")]
#[test]
fn a_linux_window_opens_with_the_largest_shipped_icon() {
    let image = image::load_from_memory(shipped_png().expect("a frame")).expect("a PNG");
    assert_eq!((image.width(), image.height()), (256, 256));
}

#[cfg(windows)]
#[test]
fn a_shortcuts_icon_file_has_the_themes_colors_and_is_the_only_one_kept() {
    let dir = ochre_testdir::tempdir().expect("a folder");
    let folder = dir.path().join("app-icon");
    let blue = Paint {
        tile: [0x20, 0x40, 0xc0],
        ink: LIMESTONE,
    };
    let names = || {
        let entries = std::fs::read_dir(&folder).expect("the folder").flatten();
        entries
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    // No shortcut starts this test program, so none changes.
    give_shortcuts(&folder, Some(SHIPPED)).expect("written");
    give_shortcuts(&folder, Some(blue)).expect("written");
    assert_eq!(names(), ["2040c0-e4e3df.ico"]);
    let file = std::fs::read(folder.join("2040c0-e4e3df.ico")).expect("the icon");
    let shipped = include_bytes!("../../ochre/assets/ochre.ico");
    let sizes = |ico: &[u8]| {
        (0..usize::from(ico[4]))
            .map(|i| ico[6 + 16 * i])
            .collect::<Vec<_>>()
    };
    let sorted = |mut sizes: Vec<u8>| {
        sizes.sort_unstable();
        sizes
    };
    assert_eq!(sorted(sizes(&file)), sorted(sizes(shipped)));
    let largest = image::load_from_memory(&file)
        .expect("an icon")
        .into_rgba8();
    assert_eq!(largest.dimensions(), (256, 256));
    assert!(has(largest.as_raw(), blue.tile) > 0 && has(largest.as_raw(), blue.ink) > 0);
    give_shortcuts(&folder, None).expect("cleared");
    assert!(names().is_empty());
}
