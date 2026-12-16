//! Phase 7.3's ratchet: `ochre-ui` is being moved off `ochre-engine` so a remote client can run
//! the same pages. Per source file this counts the facade calls (`ochre.method(`) and the
//! `ochre_engine::` paths outside test code (a `#[cfg(test)]` module or impl), and fails when a file's count grows past
//! `dev/boundary/ratchet.txt`. Moving code across the boundary lowers the numbers; regenerate the
//! file with `OCHRE_RATCHET_UPDATE=1 cargo test -p ochre-ui --test boundary_ratchet`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `(facade calls, engine paths)` in the part of `source` before its test module.
fn count(source: &str) -> (usize, usize) {
    let mut calls = 0;
    let mut paths = 0;
    let lines: Vec<&str> = source.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("#[cfg(test)]")
            && lines.get(i + 1).is_some_and(|next| {
                let next = next.trim_start();
                ["mod ", "pub(crate) mod ", "impl "]
                    .iter()
                    .any(|start| next.starts_with(start))
            })
        {
            break;
        }
        if trimmed.starts_with("//") {
            continue;
        }
        paths += line.matches("ochre_engine::").count();
        // A blocking client call is scaffolding that stands in for a facade call until its site
        // is turned into a spawn and a message.
        calls += line.matches(".call_blocking").count();
        let mut rest: &str = line;
        while let Some(at) = rest.find("ochre.") {
            let before = rest[..at].chars().next_back();
            let after = &rest[at + "ochre.".len()..];
            let name: String = after.chars().take_while(|c| is_ident(*c)).collect();
            if !before.is_some_and(is_ident)
                && !name.is_empty()
                && after[name.len()..].starts_with('(')
            {
                calls += 1;
            }
            rest = after;
        }
    }
    (calls, paths)
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .expect("read src")
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn measure() -> BTreeMap<String, (usize, usize)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    files
        .into_iter()
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            let counts = count(&text);
            let name = path
                .strip_prefix(&src)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            (counts != (0, 0)).then_some((name, counts))
        })
        .collect()
}

fn ratchet_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dev/boundary/ratchet.txt")
}

#[test]
fn counting_finds_calls_and_paths() {
    let (calls, paths) = count(
        "self.ochre.read(|s| 1);\nlet x = state.ochre.list_threads(None);\nmy_ochre.send(1);\n\
         // ochre.skipped()\nuse ochre_engine::Ochre;\nochre.field;\nclient.call_blocking::<M>(1);\n\
         #[cfg(test)]\nmod t {}\nochre.test();",
    );
    assert_eq!((calls, paths), (3, 1));
}

#[test]
fn boundary_ratchet() {
    let now = measure();
    if std::env::var_os("OCHRE_RATCHET_UPDATE").is_some() {
        let mut text = String::from("# file<TAB>facade calls<TAB>ochre_engine paths\n");
        for (file, (calls, paths)) in &now {
            text.push_str(&format!("{file}\t{calls}\t{paths}\n"));
        }
        std::fs::write(ratchet_path(), text).expect("write ratchet");
        return;
    }
    let text = std::fs::read_to_string(ratchet_path()).expect("dev/boundary/ratchet.txt");
    let allowed: BTreeMap<&str, (usize, usize)> = text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let mut parts = l.split('\t');
            Some((
                parts.next()?,
                (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?),
            ))
        })
        .collect();
    let mut grown = Vec::new();
    for (file, (calls, paths)) in &now {
        let (max_calls, max_paths) = allowed.get(file.as_str()).copied().unwrap_or((0, 0));
        if *calls > max_calls || *paths > max_paths {
            grown.push(format!(
                "{file}: {calls} calls (allowed {max_calls}), {paths} engine paths (allowed {max_paths})"
            ));
        }
    }
    assert!(
        grown.is_empty(),
        "ochre-ui reaches into the engine more than the ratchet allows:\n{}",
        grown.join("\n")
    );
}

/// The window talks to the host through the client only: the engine and the host are
/// dev-dependencies (tests build a real one), never dependencies.
#[test]
fn the_window_does_not_depend_on_the_engine() {
    let manifest =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
            .expect("manifest");
    let dependencies = manifest
        .split("[dependencies]")
        .nth(1)
        .and_then(|rest| rest.split("\n[").next())
        .expect("a [dependencies] section");
    for name in ["ochre-engine", "ochre-host", "ochre-git", "ochre-mcp"] {
        assert!(
            !dependencies.contains(name),
            "{name} must not be a dependency of ochre-ui"
        );
    }
}
