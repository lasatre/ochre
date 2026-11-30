//! T3's `ProjectFaviconResolver`: the image that stands for a project, found in its files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Image types a project icon may be (T3's `PROJECT_FAVICON_EXTENSIONS`).
pub const ICON_EXTENSIONS: [&str; 14] = [
    "avif", "bmp", "gif", "heic", "heif", "icns", "ico", "jpeg", "jpg", "png", "svg", "tif",
    "tiff", "webp",
];

/// Well-known icon files, in T3's order.
const CANDIDATES: [&str; 23] = [
    "favicon.svg",
    "favicon.ico",
    "favicon.png",
    "public/favicon.svg",
    "public/favicon.ico",
    "public/favicon.png",
    "app/favicon.ico",
    "app/favicon.png",
    "app/icon.svg",
    "app/icon.png",
    "app/icon.ico",
    "src/favicon.ico",
    "src/favicon.svg",
    "src/app/favicon.ico",
    "src/app/icon.svg",
    "src/app/icon.png",
    "assets/icon.svg",
    "assets/icon.png",
    "assets/logo.svg",
    "assets/logo.png",
    ".idea/icon.svg",
    "Resources/AppIcon.icns",
    "AppIcon.icns",
];

/// Source files that declare an icon with `<link rel="icon" href>` or `{ rel: "icon", href }`.
const SOURCES: [&str; 7] = [
    "index.html",
    "public/index.html",
    "app/routes/__root.tsx",
    "src/routes/__root.tsx",
    "app/root.tsx",
    "src/root.tsx",
    "src/index.html",
];

const SCAN_BYTES: usize = 128 * 1024;
const FOUND_FOR: Duration = Duration::from_secs(600);
const MISSING_FOR: Duration = Duration::from_secs(60);

fn is_icon(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .is_some_and(|e| ICON_EXTENSIONS.contains(&e.as_str()))
}

/// `rel` lists an icon (`icon`, `shortcut icon`), as T3 reads it.
fn rel_is_icon(rel: &str) -> bool {
    rel.split_ascii_whitespace()
        .any(|t| t.eq_ignore_ascii_case("icon"))
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before_ok = at == 0 || !lower.as_bytes()[at - 1].is_ascii_alphanumeric();
        let rest = tag[from..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let rest = rest[1..].trim_start();
        let quote = rest.chars().next()?;
        if quote == '"' || quote == '\'' {
            return rest[1..].find(quote).map(|end| &rest[1..1 + end]);
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        let value = &rest[..end];
        // An unquoted `{...}` is a JSX expression, not a path.
        return (!value.starts_with('{')).then_some(value);
    }
    None
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

/// The icon hrefs a source file declares, comments skipped.
fn declared_hrefs(text: &str) -> Vec<String> {
    let mut clean = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("<!--") {
        clean.push_str(&rest[..i]);
        rest = rest[i..].find("-->").map_or("", |j| &rest[i + j + 3..]);
    }
    clean.push_str(rest);
    let mut hrefs = vec![];
    let lower = clean.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find("<link") {
        let start = from + i;
        let end = lower[start..].find('>').map_or(lower.len(), |j| start + j);
        let tag = &clean[start..end];
        if attr(tag, "rel").is_some_and(rel_is_icon)
            && let Some(href) = attr(tag, "href")
        {
            hrefs.push(decode_entities(href));
        }
        from = end;
    }
    // JSX objects: `{ rel: "icon", href: "/favicon.svg" }`.
    let mut from = 0;
    while let Some(i) = clean[from..].find("rel:") {
        let start = from + i;
        from = start + 4;
        let Some(open) = clean[..start].rfind('{') else {
            continue;
        };
        let Some(close) = clean[start..].find('}').map(|j| start + j) else {
            continue;
        };
        let object = &clean[open..close];
        let value = |key: &str| {
            let at = object.find(&format!("{key}:"))? + key.len() + 1;
            let rest = object[at..].trim_start();
            let quote = rest
                .chars()
                .next()
                .filter(|c| matches!(c, '"' | '\'' | '`'))?;
            rest[1..].find(quote).map(|end| rest[1..1 + end].to_owned())
        };
        if value("rel").is_some_and(|r| rel_is_icon(&r))
            && let Some(href) = value("href")
        {
            hrefs.push(href);
        }
    }
    hrefs
        .into_iter()
        .filter(|h| {
            !h.starts_with("data:")
                && !h.starts_with("https:")
                && !h.starts_with("http:")
                && !h.starts_with("//")
        })
        .map(|h| {
            h.split(['?', '#'])
                .next()
                .unwrap_or_default()
                .trim_start_matches('/')
                .to_owned()
        })
        .filter(|h| !h.is_empty())
        .collect()
}

fn inside(root: &Path, path: &Path) -> bool {
    match (root.canonicalize(), path.canonicalize()) {
        (Ok(r), Ok(p)) => p.starts_with(r),
        _ => false,
    }
}

/// Finds a project's icon (T3's order): the chosen file, the well-known files, icons declared
/// in source files, then Flutter's `web/favicon.png`.
pub fn resolve(root: &Path, chosen: Option<&str>) -> Option<PathBuf> {
    if let Some(chosen) = chosen {
        let p = Path::new(chosen);
        let p = if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        };
        if is_icon(&p) {
            return Some(p);
        }
    }
    let ok = |p: PathBuf| (is_icon(&p) && inside(root, &p)).then_some(p);
    // T3's `iconPath` in the project's t3.json.
    if let crate::project_file::ProjectFile::Valid {
        icon_path: Some(path),
        ..
    } = crate::project_file::read(root)
        && let Some(found) = ok(root.join(path.trim_start_matches('/')))
    {
        return Some(found);
    }
    if let Some(found) = CANDIDATES.iter().find_map(|c| ok(root.join(c))) {
        return Some(found);
    }
    for source in SOURCES {
        let file = root.join(source);
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(SCAN_BYTES)]).into_owned();
        let dir = Path::new(source).parent().unwrap_or(Path::new(""));
        for href in declared_hrefs(&text) {
            let mut tries = vec![root.join("public").join(&href), root.join(&href)];
            if source.ends_with(".html") && !dir.as_os_str().is_empty() {
                tries.push(root.join(dir).join(&href));
            }
            if let Some(found) = tries.into_iter().find_map(ok) {
                return Some(found);
            }
        }
    }
    ok(root.join("web/favicon.png"))
}

/// Resolved icons by project folder and chosen file, kept 10 minutes (1 when none was found).
#[derive(Default)]
pub(crate) struct Cache(Mutex<HashMap<(String, Option<String>), Entry>>);

struct Entry {
    at: Instant,
    checked: Instant,
    found: Option<PathBuf>,
}

/// How often a cached icon is checked to still exist; the UI asks every frame.
const RECHECK: Duration = Duration::from_secs(5);

impl Cache {
    pub(crate) fn get(&self, root: &str, chosen: Option<&str>) -> Option<PathBuf> {
        let key = (root.to_owned(), chosen.map(str::to_owned));
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = map.get_mut(&key) {
            let ttl = if e.found.is_some() {
                FOUND_FOR
            } else {
                MISSING_FOR
            };
            let fresh = e.at.elapsed() < ttl;
            // A deleted icon falls back soon after, as T3 checks each hit.
            let recheck = e.checked.elapsed() >= RECHECK;
            let still_there = !recheck || e.found.as_ref().is_none_or(|p| p.is_file());
            if fresh && still_there {
                if recheck {
                    e.checked = Instant::now();
                }
                return e.found.clone();
            }
        }
        let found = resolve(Path::new(root), chosen);
        if map.len() >= 512 {
            map.clear();
        }
        let now = Instant::now();
        map.insert(
            key,
            Entry {
                at: now,
                checked: now,
                found: found.clone(),
            },
        );
        found
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn link_tags_and_jsx_objects_name_icons() {
        let html = r#"<!-- <link rel="icon" href="/old.png"> -->
            <link rel="stylesheet" href="/a.css"><link href="/brand/mark.svg?v=2" rel="shortcut icon">
            <link rel="icon" href="https://cdn/x.png">"#;
        assert_eq!(declared_hrefs(html), vec!["brand/mark.svg"]);
        let tsx = r#"links: [{ rel: "icon", href: "/favicon.ico" }, { rel: 'preload', href: '/f.woff' }]"#;
        assert_eq!(declared_hrefs(tsx), vec!["favicon.ico"]);
    }

    #[test]
    fn well_known_files_win_over_declared_ones_and_need_an_image_type() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("public/img")).unwrap();
        std::fs::write(
            root.join("index.html"),
            r#"<link rel="icon" href="/img/i.png">"#,
        )
        .unwrap();
        std::fs::write(root.join("public/img/i.png"), b"png").unwrap();
        assert_eq!(
            resolve(root, None),
            Some(root.join("public").join("img/i.png"))
        );
        std::fs::write(root.join("favicon.svg"), b"<svg/>").unwrap();
        assert_eq!(resolve(root, None), Some(root.join("favicon.svg")));
        std::fs::write(root.join("notes.txt"), b"x").unwrap();
        assert_eq!(
            resolve(root, Some("notes.txt")),
            Some(root.join("favicon.svg"))
        );
    }
}
