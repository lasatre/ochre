//! The icon a desktop entry names, found in the icon themes and drawn.

use std::path::{Path, PathBuf};

use super::entries::{self, Dirs, Entry, section};
use crate::Image;

/// Pixels a side of what comes out.
const SIZE: u32 = 32;
/// Searched after the user's theme and `hicolor`, where programs put their own.
const COMMON: [&str; 6] = ["Adwaita", "breeze", "Yaru", "Papirus", "Humanity", "gnome"];
const LARGEST_FILE: u64 = 4 * 1024 * 1024;

/// The icon of a program, or of the entry when `path` is a `.desktop` file.
pub(crate) fn of_file(path: &str) -> Option<Image> {
    let dirs = Dirs::from_process();
    let entry = entry_of(Path::new(path), &dirs)?;
    draw(&find(entry.icon.as_deref()?, &dirs)?)
}

pub(crate) fn entry_of(path: &Path, dirs: &Dirs) -> Option<Entry> {
    if path.extension().is_some_and(|e| e == "desktop") {
        Entry::read(path)
    } else {
        entries::of_program(path, dirs)
    }
}

fn find(name: &str, dirs: &Dirs) -> Option<PathBuf> {
    if name.starts_with('/') {
        return Some(PathBuf::from(name)).filter(|p| p.is_file());
    }
    // Some entries carry the file's ending, which the specification does not allow.
    let name = [".png", ".svg", ".xpm"]
        .iter()
        .find_map(|e| name.strip_suffix(e))
        .unwrap_or(name);
    let mut bases = vec![dirs.home.join(".icons")];
    bases.extend(dirs.data.iter().map(|d| d.join("icons")));
    let mut themes = Vec::new();
    for theme in chosen_theme(dirs)
        .into_iter()
        .chain(["hicolor".to_owned()])
        .chain(COMMON.map(str::to_owned))
    {
        with_parents(theme, &bases, &mut themes);
    }
    let files = |dir: PathBuf| ["png", "svg"].map(|e| dir.join(format!("{name}.{e}")));
    themes
        .iter()
        .find_map(|theme| {
            let folders = folders(theme, &bases);
            folders
                .iter()
                .flat_map(|folder| bases.iter().map(move |b| b.join(theme).join(folder)))
                .flat_map(files)
                .find(|p| p.is_file())
        })
        .or_else(|| {
            let loose = dirs.data.iter().map(|d| d.join("pixmaps"));
            loose
                .chain(bases.clone())
                .flat_map(files)
                .find(|p| p.is_file())
        })
}

/// The theme set for GTK or KDE programs. GNOME keeps its own in a database that takes a library
/// to read.
fn chosen_theme(dirs: &Dirs) -> Option<String> {
    let read = |file: &str, part: &str, key: &str| {
        let text = std::fs::read_to_string(dirs.config.first()?.join(file)).ok()?;
        section(&text, part).remove(key).filter(|v| !v.is_empty())
    };
    let gtk = || read("gtk-3.0/settings.ini", "Settings", "gtk-icon-theme-name");
    let kde = || read("kdeglobals", "Icons", "Theme");
    if dirs.desktops.iter().any(|d| d == "kde") {
        kde().or_else(gtk)
    } else {
        gtk().or_else(kde)
    }
}

fn index(theme: &str, bases: &[PathBuf]) -> Option<String> {
    bases
        .iter()
        .find_map(|b| std::fs::read_to_string(b.join(theme).join("index.theme")).ok())
}

fn with_parents(theme: String, bases: &[PathBuf], out: &mut Vec<String>) {
    if theme.contains('/') || out.contains(&theme) || out.len() > 16 {
        return;
    }
    let parents = index(&theme, bases)
        .and_then(|text| section(&text, "Icon Theme").remove("Inherits"))
        .unwrap_or_default();
    out.push(theme);
    for parent in parents.split(',').map(str::trim) {
        // It comes last, whoever inherits it.
        if !parent.is_empty() && parent != "hicolor" {
            with_parents(parent.to_owned(), bases, out);
        }
    }
}

/// The folders of a theme, the best size first: the next larger one looks better than a smaller.
fn folders(theme: &str, bases: &[PathBuf]) -> Vec<String> {
    let mut sized: Vec<(u32, String)> = Vec::new();
    if let Some(text) = index(theme, bases) {
        let head = section(&text, "Icon Theme");
        let names = ["Directories", "ScaledDirectories"]
            .iter()
            .filter_map(|k| head.get(*k))
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .filter(|n| !n.is_empty() && !n.contains(".."));
        for name in names {
            let part = section(&text, name);
            let number = |key: &str| part.get(key).and_then(|v| v.parse::<u32>().ok());
            let Some(size) = number("Size") else { continue };
            let scale = number("Scale").unwrap_or(1);
            let grows = part.get("Type").is_some_and(|t| t == "Scalable");
            let fits = grows
                && number("MinSize").unwrap_or(size) <= SIZE
                && number("MaxSize").unwrap_or(size) >= SIZE;
            let size = if fits {
                SIZE
            } else {
                size.saturating_mul(scale)
            };
            sized.push((size, name.to_owned()));
        }
    }
    if theme == "hicolor" {
        // Programs use these whatever the index says, and a home folder often has no index.
        for size in [32, 48, 64, 128, 256, 512, 24, 22, 16] {
            sized.push((size, format!("{size}x{size}/apps")));
        }
        sized.push((SIZE, "scalable/apps".into()));
    }
    sized.sort_by_key(|(size, _)| match size.checked_sub(SIZE) {
        Some(more) => more,
        None => 10_000 + (SIZE - size),
    });
    sized.into_iter().map(|(_, name)| name).collect()
}

fn draw(file: &Path) -> Option<Image> {
    if file.metadata().ok()?.len() > LARGEST_FILE {
        return None;
    }
    let data = std::fs::read(file).ok()?;
    let pixels = if data.starts_with(b"\x89PNG") {
        let icon = image::load_from_memory_with_format(&data, image::ImageFormat::Png).ok()?;
        icon.resize(SIZE, SIZE, image::imageops::FilterType::CatmullRom)
            .to_rgba8()
    } else {
        svg(&data)?
    };
    Some(Image {
        width: pixels.width(),
        height: pixels.height(),
        rgba: pixels.into_raw(),
    })
}

fn svg(data: &[u8]) -> Option<image::RgbaImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(data, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = SIZE as f32 / size.width().max(size.height());
    let mut canvas = tiny_skia::Pixmap::new(SIZE, SIZE)?;
    let middle = |side: f32| (SIZE as f32 - side * scale) / 2.0;
    let place = tiny_skia::Transform::from_scale(scale, scale)
        .post_translate(middle(size.width()), middle(size.height()));
    resvg::render(&tree, place, &mut canvas.as_mut());
    let rgba = canvas
        .pixels()
        .iter()
        .flat_map(|p| {
            let p = p.demultiply();
            [p.red(), p.green(), p.blue(), p.alpha()]
        })
        .collect();
    image::RgbaImage::from_raw(SIZE, SIZE, rgba)
}

#[cfg(test)]
mod tests {
    use super::super::entries::testing::Desk;
    use super::*;

    const RED: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#f00"/></svg>"##;

    fn png(desk: &Desk, path: &str, side: u32) {
        let file = desk.write(path, "");
        image::RgbaImage::from_pixel(side, side, image::Rgba([0, 0, 255, 255]))
            .save_with_format(file, image::ImageFormat::Png)
            .expect("png");
    }

    #[test]
    fn the_next_larger_icon_is_drawn_small() {
        let desk = Desk::new();
        png(&desk, "data/icons/hicolor/16x16/apps/app.png", 16);
        png(&desk, "data/icons/hicolor/128x128/apps/app.png", 128);
        png(&desk, "data/icons/hicolor/48x48/apps/app.png", 48);
        let file = find("app", &desk.dirs).expect("found");
        assert!(file.ends_with("48x48/apps/app.png"), "{file:?}");
        let icon = draw(&file).expect("drawn");
        assert_eq!((icon.width, icon.height), (32, 32));
        assert_eq!(icon.rgba[..4], [0, 0, 255, 255]);
    }

    #[test]
    fn the_users_theme_and_its_parents_come_before_the_programs_own() {
        let desk = Desk::new();
        desk.write("data/icons/hicolor/scalable/apps/app.svg", RED);
        desk.write(
            "config/gtk-3.0/settings.ini",
            "[Settings]\ngtk-icon-theme-name=Mine\n",
        );
        desk.write(
            "data/icons/Mine/index.theme",
            "[Icon Theme]\nInherits=Base,hicolor\nDirectories=\n",
        );
        desk.write(
            "data/icons/Base/index.theme",
            "[Icon Theme]\nDirectories=apps/48\n[apps/48]\nSize=48\nType=Scalable\nMinSize=16\nMaxSize=256\n",
        );
        assert!(find("app", &desk.dirs).is_some_and(|p| p.ends_with("scalable/apps/app.svg")));
        desk.write("data/icons/Base/apps/48/app.svg", RED);
        let file = find("app", &desk.dirs).expect("found");
        assert!(file.ends_with("Base/apps/48/app.svg"), "{file:?}");
        let icon = draw(&file).expect("drawn");
        assert_eq!(icon.rgba[4 * (32 * 16 + 16)..][..4], [255, 0, 0, 255]);
    }

    #[test]
    fn loose_and_named_files_are_found_and_nothing_else() {
        let desk = Desk::new();
        let file = desk.write("data/pixmaps/old.svg", RED);
        assert_eq!(find("old.svg", &desk.dirs), Some(file.clone()));
        assert_eq!(find(&file.to_string_lossy(), &desk.dirs), Some(file));
        assert_eq!(find("none", &desk.dirs), None);
        assert!(draw(&desk.write("bad.svg", "no picture")).is_none());
    }
}
