//! `std::time::{Instant, SystemTime}::now()` panics on `wasm32-unknown-unknown`, so the crates
//! the browser build links take their clock from `ochre_core::time` (ADR-031). This scans their
//! sources for the `std` clock; the native-only parts are exempt.

use std::path::{Path, PathBuf};

const CLOCK: [&str; 3] = ["Instant", "SystemTime", "UNIX_EPOCH"];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("source folder").flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "native") {
                continue;
            }
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn browser_crates_do_not_read_the_std_clock() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for name in ["ochre-ui", "ochre-client", "ochre-wire", "ochre-core"] {
        sources(&crates.join(name).join("src"), &mut files);
    }
    let mut found = Vec::new();
    for path in files {
        // The native WebSocket link, the clock shim itself, and the clip player, which compares
        // the times of files and reads no clock.
        if ["ws.rs", "time.rs", "media_player.rs"]
            .iter()
            .any(|name| path.ends_with(name))
        {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("source file");
        for (number, line) in text.lines().enumerate() {
            let line = line.trim_start();
            if line.starts_with("//") {
                continue;
            }
            let bad = CLOCK.iter().any(|name| {
                line.contains(&format!("std::time::{name}"))
                    || (line.starts_with("use std::time::{") && line.contains(name))
            });
            if bad {
                found.push(format!("{}:{}: {line}", path.display(), number + 1));
            }
        }
    }
    assert!(
        found.is_empty(),
        "use ochre_core::time instead of the std clock:\n{}",
        found.join("\n")
    );
}
