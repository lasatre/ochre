//! The timeline's picture of a published page: a PNG of the page at the row's width in the
//! theme the window shows, saved next to the page and found again by the same key.
//!
//! T3 keeps every page live in the timeline. A live web view cannot be clipped by a scrolling
//! list, takes the wheel and covers overlays, so Ochre shows this picture and opens one live
//! view only for full screen (see HANDOFF).

use std::path::{Path, PathBuf};

pub use ochre_wire::html_render::snapshot::*;

/// Snapshots kept per page across widths, themes and scales; the oldest go first.
const KEPT_PER_PAGE: usize = 6;

/// A finished picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub path: PathBuf,
    /// How tall the page is at this width, in CSS pixels.
    pub content_height: u32,
}

/// The saved picture for `key`, if there is one.
pub fn find(dir: &Path, key: &SnapshotKey) -> Option<Snapshot> {
    let stem = key.stem();
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(&stem) else {
            continue;
        };
        if let Some(height) = rest
            .strip_suffix(".png")
            .and_then(|h| h.parse::<u32>().ok())
        {
            return Some(Snapshot {
                path: entry.path(),
                content_height: height,
            });
        }
    }
    None
}

/// The page a snapshot file belongs to, from its name.
pub fn page_of(file_name: &str) -> Option<&str> {
    let (page, rest) = file_name.split_once('.')?;
    (rest.starts_with('w') && rest.ends_with(".png") && page.ends_with("-html")).then_some(page)
}

/// Removes the pictures of other themes and the oldest of the page's others, after `kept` was
/// saved: a theme change makes the old pictures worth nothing.
pub fn prune(dir: &Path, kept: &SnapshotKey) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut others: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if page_of(&name) != Some(kept.attachment_id.as_str()) {
            continue;
        }
        let theme = format!(".t{:016x}.", kept.theme);
        if !name.contains(&theme) {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        if name.starts_with(&kept.stem()) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        others.push((modified, entry.path()));
    }
    others.sort();
    let extra = (others.len() + 1).saturating_sub(KEPT_PER_PAGE);
    for (_, path) in others.into_iter().take(extra) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_render::theme::default_theme;

    fn key(width: f32, scale: f32, dark: bool) -> SnapshotKey {
        SnapshotKey::new("t-1-html", width, scale, &default_theme(dark))
    }

    #[test]
    fn rows_render_at_their_width_rounded_down_within_limits() {
        assert_eq!(width_bucket(728.0), 728);
        assert_eq!(width_bucket(735.9), 728);
        assert_eq!(width_bucket(736.0), 736);
        assert_eq!(width_bucket(10.0), MIN_WIDTH);
        assert_eq!(width_bucket(9_000.0), MAX_WIDTH);
        assert_eq!(width_bucket(f32::NAN), MIN_WIDTH);
    }

    #[test]
    fn the_scale_gives_way_to_the_size_limit_but_not_below_one() {
        assert_eq!(effective_scale(1.5, 1_000), 1.5);
        assert_eq!(effective_scale(2.0, 8_000), 1.02);
        assert_eq!(effective_scale(2.0, 20_000), 1.0);
        assert_eq!(effective_scale(0.5, 100), 1.0);
        assert_eq!(effective_scale(f32::NAN, 100), 1.0);
    }

    #[test]
    fn a_key_changes_with_width_bucket_scale_and_theme_only() {
        let base = key(728.0, 1.5, true);
        assert_eq!(base, key(733.0, 1.5, true));
        assert_ne!(base, key(736.0, 1.5, true));
        assert_ne!(base, key(728.0, 1.0, true));
        assert_ne!(base, key(728.0, 1.5, false));
        let mut tweaked = default_theme(true);
        tweaked.variables[0].1 = "#123456".into();
        assert_ne!(
            base.theme,
            SnapshotKey::new("t-1-html", 728.0, 1.5, &tweaked).theme
        );
    }

    #[test]
    fn a_saved_picture_is_found_by_its_key_with_its_height() {
        let dir = tempfile::tempdir().expect("dir");
        let dark = key(728.0, 1.5, true);
        assert!(find(dir.path(), &dark).is_none());
        std::fs::write(dir.path().join(dark.file_name(412)), "png").expect("write");
        let found = find(dir.path(), &dark).expect("found");
        assert_eq!(found.content_height, 412);
        assert!(found.path.ends_with(dark.file_name(412)));
        assert!(find(dir.path(), &key(728.0, 1.5, false)).is_none());
        assert!(find(dir.path(), &key(800.0, 1.5, true)).is_none());
    }

    #[test]
    fn a_new_theme_removes_the_old_pictures_and_the_oldest_beyond_the_limit() {
        let dir = tempfile::tempdir().expect("dir");
        let light = key(728.0, 1.0, false);
        std::fs::write(dir.path().join(light.file_name(300)), "x").expect("write");
        let other_page = SnapshotKey::new("t-2-html", 728.0, 1.0, &default_theme(false));
        std::fs::write(dir.path().join(other_page.file_name(300)), "x").expect("write");
        let dark = key(728.0, 1.0, true);
        std::fs::write(dir.path().join(dark.file_name(310)), "x").expect("write");
        prune(dir.path(), &dark);
        assert!(find(dir.path(), &light).is_none(), "the old theme's");
        assert!(find(dir.path(), &dark).is_some());
        assert!(find(dir.path(), &other_page).is_some(), "another page's");
        for width in (240..).step_by(8).take(10) {
            let other = key(width as f32, 1.0, true);
            std::fs::write(dir.path().join(other.file_name(10)), "x").expect("write");
        }
        prune(dir.path(), &dark);
        let left = std::fs::read_dir(dir.path())
            .expect("dir")
            .flatten()
            .filter(|e| page_of(&e.file_name().to_string_lossy()) == Some("t-1-html"))
            .count();
        assert_eq!(left, KEPT_PER_PAGE);
        assert!(find(dir.path(), &dark).is_some(), "the kept one stays");
    }

    #[test]
    fn a_snapshot_file_names_its_page() {
        let name = key(728.0, 1.5, true).file_name(10);
        assert_eq!(page_of(&name), Some("t-1-html"));
        assert_eq!(page_of("t-1-html.html"), None);
        assert_eq!(page_of("photo.png"), None);
    }
}
