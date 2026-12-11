#![expect(clippy::unwrap_used, reason = "tests")]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use serde_json::json;
use sha2::{Digest, Sha256};

use super::super::Mode;
use super::*;

/// A registry on a loopback port that answers canned paths and records what was asked.
struct Registry {
    base: String,
    asked: Arc<Mutex<Vec<String>>>,
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (!(crc & 1)).wrapping_add(1));
        }
    }
    !crc
}

/// A ZIP of `files`, deflated or stored.
fn zip(files: &[(&str, &[u8])], deflate: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in files {
        let packed = if deflate {
            let mut enc =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            enc.write_all(data).unwrap();
            enc.finish().unwrap()
        } else {
            data.to_vec()
        };
        let method: u16 = if deflate { 8 } else { 0 };
        let offset = out.len() as u32;
        let crc = crc32(data);
        let header = |local: bool| {
            let mut h = Vec::new();
            h.extend(if local {
                0x0403_4b50u32.to_le_bytes().to_vec()
            } else {
                0x0201_4b50u32.to_le_bytes().to_vec()
            });
            if !local {
                h.extend(20u16.to_le_bytes());
            }
            h.extend(20u16.to_le_bytes());
            h.extend(0u16.to_le_bytes());
            h.extend(method.to_le_bytes());
            h.extend([0u8; 4]);
            h.extend(crc.to_le_bytes());
            h.extend((packed.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes());
            if !local {
                h.extend([0u8; 6]);
                h.extend(0u32.to_le_bytes());
                h.extend(offset.to_le_bytes());
            }
            h.extend(name.as_bytes());
            h
        };
        out.extend(header(true));
        out.extend(&packed);
        directory.extend(header(false));
    }
    let start = out.len() as u32;
    out.extend(&directory);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((directory.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn theme_json(background: &str, include: Option<&str>) -> String {
    match include {
        Some(include) => format!(
            r##"{{ "include": "{include}", "colors": {{ "editor.background": "{background}" }} }}"##
        ),
        None => format!(
            r##"{{ // comment
              "colors": {{ "editor.background": "{background}", "editor.foreground": "#dddddd",
                           "focusBorder": "#6688ff", "button.background": "#336699", "ignored.color": "#123456" }},
              "tokenColors": [] }}"##
        ),
    }
}

fn manifest(license: &str, themes: serde_json::Value) -> String {
    json!({
        "publisher": "acme", "name": "night", "version": "1.2.3", "license": license,
        "contributes": { "themes": themes }
    })
    .to_string()
}

fn vsix(license: &str) -> Vec<u8> {
    let themes = json!([
        { "label": "Night Dark", "uiTheme": "vs-dark", "path": "./themes/dark.json" },
        { "label": "Night Light", "uiTheme": "vs", "path": "./themes/light.json" },
    ]);
    zip(
        &[
            (
                "extension/package.json",
                manifest(license, themes).as_bytes(),
            ),
            (
                "extension/themes/base.json",
                theme_json("#fbfbfb", None).as_bytes(),
            ),
            (
                "extension/themes/dark.json",
                theme_json("#0b0d12", None).as_bytes(),
            ),
            (
                "extension/themes/light.json",
                theme_json("#f4f4f8", Some("./base.json")).as_bytes(),
            ),
        ],
        true,
    )
}

fn routes(base_for_files: &str, package: &[u8], license: &str) -> HashMap<String, (u16, Vec<u8>)> {
    let detail = |name: &str, license: &str| {
        json!({
            "namespace": "acme", "name": name, "displayName": format!("{name} theme"),
            "version": "1.2.3", "license": license, "description": "A theme.", "downloadCount": 1500,
            "repository": "https://github.com/acme/night",
            "files": {
                "manifest": format!("{base_for_files}/files/{name}/package.json"),
                "sha256": format!("{base_for_files}/files/{name}/vsix.sha256"),
                "download": format!("{base_for_files}/files/{name}/night.vsix"),
                "icon": format!("{base_for_files}/files/{name}/icon.png"),
            }
        })
        .to_string()
        .into_bytes()
    };
    let themes = json!([{ "label": "Night", "uiTheme": "vs-dark", "path": "./t.json" }]);
    let mut r = HashMap::new();
    r.insert(
        "/api/-/search".into(),
        (
            200,
            json!({ "extensions": [
                { "namespace": "acme", "name": "night" },
                { "namespace": "acme", "name": "gpl" },
                { "namespace": "acme", "name": "plain" },
            ]})
            .to_string()
            .into_bytes(),
        ),
    );
    r.insert("/api/acme/night".into(), (200, detail("night", license)));
    r.insert("/api/acme/gpl".into(), (200, detail("gpl", "GPL-3.0")));
    r.insert("/api/acme/plain".into(), (200, detail("plain", "MIT")));
    r.insert(
        "/files/night/package.json".into(),
        (200, manifest(license, themes).into_bytes()),
    );
    r.insert(
        "/files/plain/package.json".into(),
        (200, br#"{"license":"MIT","contributes":{}}"#.to_vec()),
    );
    r.insert("/files/gpl/package.json".into(), (200, b"{}".to_vec()));
    for name in ["night", "plain", "gpl"] {
        r.insert(format!("/files/{name}/night.vsix"), (200, package.to_vec()));
    }
    r.insert(
        "/files/night/vsix.sha256".into(),
        (200, format!("{}  night.vsix\n", sha(package)).into_bytes()),
    );
    r
}

#[test]
fn a_search_keeps_supported_theme_extensions_and_never_leaves_the_registry() {
    let package = vsix("MIT");
    // The address is only known once the server is up: serve first, then fill the routes in.
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", probe.local_addr().unwrap());
    drop(probe);
    let registry = serve_on(&base, routes(&base, &package, "MIT"));
    let found = search(&registry.base, "  night ", Sort::Rating).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let e = &found[0];
    assert_eq!(e.id, "acme.night");
    assert_eq!(e.name, "night theme");
    assert_eq!(e.collection_id, "open-vsx:acme.night");
    assert_eq!(e.download_count, 1500);
    assert_eq!(e.license, "MIT");
    assert_eq!(
        e.source_url.as_deref(),
        Some("https://github.com/acme/night")
    );
    assert!(e.icon_url.as_deref().unwrap().starts_with(&base));
    let asked = registry.asked.lock().unwrap().clone();
    let query = asked.iter().find(|a| a.contains("/api/-/search")).unwrap();
    assert!(
        query.contains("query=night") && query.contains("category=Themes"),
        "{query}"
    );
    assert!(
        query.contains("sortBy=rating") && query.contains("size=16"),
        "{query}"
    );
    assert!(
        search(&registry.base, "   ", Sort::Rating)
            .unwrap()
            .is_empty()
    );
}

/// Serves on the address `base` names (picked a moment ago).
fn serve_on(base: &str, routes: HashMap<String, (u16, Vec<u8>)>) -> Registry {
    let address = base.trim_start_matches("http://");
    let listener = TcpListener::bind(address).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let routes = routes.clone();
            let log = log.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let mut line = head.lines().next().unwrap_or("").split_whitespace();
                let (method, target) = (line.next().unwrap_or(""), line.next().unwrap_or(""));
                log.lock().unwrap().push(format!("{method} {target}"));
                let path = target.split('?').next().unwrap_or("");
                let (status, body) = routes
                    .get(path)
                    .cloned()
                    .unwrap_or((404, b"not found".to_vec()));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                if method != "HEAD" {
                    let _ = stream.write_all(&body);
                }
            });
        }
    });
    Registry {
        base: base.to_owned(),
        asked,
    }
}

fn extension(base: &str) -> Extension {
    Extension {
        id: "acme.night".into(),
        collection_id: "open-vsx:acme.night".into(),
        name: "Night".into(),
        publisher: "acme".into(),
        description: String::new(),
        download_count: 0,
        icon_url: None,
        source_url: None,
        manifest_url: format!("{base}/files/night/package.json"),
        sha256_url: format!("{base}/files/night/vsix.sha256"),
        vsix_url: format!("{base}/files/night/night.vsix"),
        version: "1.2.3".into(),
        license: "MIT".into(),
    }
}

fn registry_with(package: &[u8], license: &str) -> Registry {
    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", probe.local_addr().unwrap());
    drop(probe);
    serve_on(&base, routes(&base, package, license))
}

#[test]
fn an_install_pairs_light_and_dark_resolves_includes_and_keeps_stable_ids() {
    let package = vsix("MIT");
    let registry = registry_with(&package, "MIT");
    let imported = import(&extension(&registry.base)).unwrap();
    assert_eq!(imported.collection.id, "open-vsx:acme.night");
    assert_eq!(imported.themes.len(), 1, "{:?}", imported.themes);
    let theme = &imported.themes[0];
    assert_eq!(theme.label, "Night");
    assert_eq!(theme.modes().len(), 2);
    assert!(theme.id.starts_with("ovx-theme-"));
    assert_eq!(theme.collection.as_ref(), Some(&imported.collection));
    // The light half takes the including file's background over the base's.
    let light = theme.colors_for(Mode::Light).unwrap();
    assert_eq!(
        super::super::palette::to_hex(&light["canvas"]).as_deref(),
        Some("#f4f4f8")
    );
    let again = import(&extension(&registry.base)).unwrap();
    assert_eq!(again.themes[0].id, theme.id);
}

#[test]
fn a_package_that_fails_its_checks_installs_nothing() {
    let package = vsix("MIT");
    let registry = registry_with(&package, "MIT");
    // A checksum for other bytes.
    let mut bad = extension(&registry.base);
    bad.sha256_url = format!("{}/files/gpl/package.json", registry.base);
    assert_eq!(
        import(&bad).unwrap_err(),
        "That Open VSX theme has an invalid checksum."
    );
    // A package that is another extension's.
    let mut other = extension(&registry.base);
    other.version = "9.9.9".into();
    assert_eq!(
        import(&other).unwrap_err(),
        "That extension package does not match the selected Open VSX theme."
    );
    // A license the package does not carry.
    let mut license = extension(&registry.base);
    license.license = "Apache-2.0".into();
    assert!(import(&license).is_err());
    // Wrong bytes against a right-looking checksum.
    let wrong = registry_with(&package, "MIT");
    let mut tampered = extension(&wrong.base);
    tampered.vsix_url = format!("{}/files/night/package.json", wrong.base);
    assert_eq!(
        import(&tampered).unwrap_err(),
        "That Open VSX theme failed its integrity check."
    );
}

#[test]
fn addresses_off_the_registry_are_refused() {
    let base = Url::parse("http://127.0.0.1:9").unwrap();
    let ok = Value::String("http://127.0.0.1:9/a".into());
    assert!(trusted(&base, Some(&ok)).is_some());
    for bad in [
        "http://127.0.0.1:10/a",
        "https://127.0.0.1:9/a",
        "http://evil.example/a",
        "not a url",
    ] {
        assert!(
            trusted(&base, Some(&Value::String(bad.into()))).is_none(),
            "{bad}"
        );
    }
    assert!(trusted(&base, None).is_none());
    let detail = json!({
        "namespace": "a", "name": "b", "version": "1", "license": "MIT",
        "files": { "manifest": "http://evil.example/m", "sha256": "http://127.0.0.1:9/s", "download": "http://127.0.0.1:9/d" }
    });
    assert!(extension_from_detail(&base, &detail).is_err());
}

#[test]
fn package_paths_stay_inside_the_package() {
    assert_eq!(
        normalize_path("./themes/a.json", "extension/").unwrap(),
        "extension/themes/a.json"
    );
    assert_eq!(
        normalize_path("../b.json", "extension/themes/a.json").unwrap(),
        "extension/b.json"
    );
    for bad in ["../../x", "/etc/passwd", "C:\\x", "a\0b"] {
        assert!(normalize_path(bad, "extension/").is_err(), "{bad}");
    }
}

#[test]
fn a_hostile_zip_is_refused_before_anything_is_unpacked() {
    // Highly compressible data past the ratio limit.
    let bomb = zip(
        &[("extension/big.json", &vec![b' '; 4 * 1024 * 1024])],
        true,
    );
    assert_eq!(
        directory(&bomb).err().as_deref(),
        Some("That extension package has an unsafe compression ratio.")
    );
    // Too many files.
    let names: Vec<String> = (0..5_001).map(|i| format!("extension/f{i}")).collect();
    let many = zip(
        &names
            .iter()
            .map(|n| (n.as_str(), &b"x"[..]))
            .collect::<Vec<_>>(),
        false,
    );
    assert_eq!(
        directory(&many).err().as_deref(),
        Some("That extension package has too many files.")
    );
    // An entry that climbs out of the package.
    let escape = zip(&[("extension/../../evil", b"x")], false);
    assert!(directory(&escape).is_err());
    assert!(directory(b"not a zip at all, but long enough to look at the end of").is_err());
    // A fine one lists its files and reads them back, deflated or stored.
    for deflate in [true, false] {
        let ok = zip(&[("extension/package.json", b"{\"a\":1}")], deflate);
        let entries = directory(&ok).unwrap();
        assert_eq!(
            read_text(&ok, &entries, "extension/package.json", "x").unwrap(),
            "{\"a\":1}"
        );
        assert!(read_text(&ok, &entries, "extension/missing", "Missing").is_err());
    }
}

#[test]
fn includes_are_bounded_and_unused_colors_are_dropped() {
    let a = theme_json("#000000", Some("./b.json"));
    let b = theme_json("#111111", Some("./a.json"));
    let package = zip(
        &[
            ("extension/a.json", a.as_bytes()),
            ("extension/b.json", b.as_bytes()),
            ("extension/c.json", theme_json("#222222", None).as_bytes()),
        ],
        false,
    );
    let entries = directory(&package).unwrap();
    let mut files = Package {
        bytes: &package,
        entries: &entries,
        cache: Default::default(),
        files: 0,
    };
    assert_eq!(
        files.theme("extension/a.json", &[]).unwrap_err(),
        "Theme includes contain a cycle."
    );
    let c = files.theme("extension/c.json", &[]).unwrap();
    let colors = c["colors"].as_object().unwrap();
    assert!(colors.contains_key("editor.background") && !colors.contains_key("ignored.color"));
}
