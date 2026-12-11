//! The files a reader marked viewed on a host that keeps no such marks (GitLab keeps them in the
//! browser, so T3 stores them with the environment). A mark is the hash of the file's diff when
//! it was made: a file whose diff changed since reads `DISMISSED`, as on GitHub.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

fn store(home: &Path) -> PathBuf {
    home.join("viewed-files.json")
}

fn key(host: &str, repo: &str, number: u64) -> String {
    format!("{}/{repo}#{number}", host.to_ascii_lowercase())
}

/// Each file's diff hash, from a unified patch with `diff --git` headers.
pub fn diff_hashes(patch: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut current: Option<(String, Vec<&str>)> = None;
    let mut finish = |current: Option<(String, Vec<&str>)>| {
        if let Some((path, lines)) = current {
            let digest = Sha256::digest(lines.join("\n").as_bytes());
            out.insert(path, format!("{digest:x}"));
        }
    };
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            finish(current.take());
            let path = rest
                .split_once(" b/")
                .map_or(rest, |(_, b)| b)
                .trim()
                .to_owned();
            current = Some((path, vec![]));
        } else if let Some((_, lines)) = current.as_mut() {
            lines.push(line);
        }
    }
    finish(current);
    out
}

fn load(home: &Path) -> BTreeMap<String, BTreeMap<String, String>> {
    std::fs::read_to_string(store(home))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Each changed file's mark: `VIEWED`, `UNVIEWED` or `DISMISSED`.
pub fn marks(
    home: &Path,
    host: &str,
    repo: &str,
    number: u64,
    patch: &str,
) -> BTreeMap<String, String> {
    let saved = load(home)
        .remove(&key(host, repo, number))
        .unwrap_or_default();
    diff_hashes(patch)
        .into_iter()
        .map(|(path, hash)| {
            let state = match saved.get(&path) {
                Some(h) if *h == hash => "VIEWED",
                Some(_) => "DISMISSED",
                None => "UNVIEWED",
            };
            (path, state.to_owned())
        })
        .collect()
}

/// Ticks a file (remembering its diff as it is now) or clears it.
pub fn set(
    home: &Path,
    host: &str,
    repo: &str,
    number: u64,
    path: &str,
    viewed: bool,
    patch: &str,
) -> Result<(), String> {
    let mut all = load(home);
    let entry = all.entry(key(host, repo, number)).or_default();
    if viewed {
        let hash = diff_hashes(patch)
            .remove(path)
            .ok_or_else(|| format!("{path} is not changed in this merge request."))?;
        entry.insert(path.to_owned(), hash);
    } else {
        entry.remove(path);
    }
    std::fs::write(
        store(home),
        serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    const PATCH: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-1\n+2\n";

    #[test]
    fn marks_follow_a_files_diff() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert_eq!(
            marks(home, "gitlab.com", "g/p", 1, PATCH)["a.rs"],
            "UNVIEWED"
        );
        set(home, "gitlab.com", "g/p", 1, "a.rs", true, PATCH).unwrap();
        let m = marks(home, "GitLab.com", "g/p", 1, PATCH);
        assert_eq!(
            (m["a.rs"].as_str(), m["b.rs"].as_str()),
            ("VIEWED", "UNVIEWED")
        );
        let changed = PATCH.replace("+y", "+z");
        assert_eq!(
            marks(home, "gitlab.com", "g/p", 1, &changed)["a.rs"],
            "DISMISSED"
        );
        set(home, "gitlab.com", "g/p", 1, "a.rs", false, PATCH).unwrap();
        assert_eq!(
            marks(home, "gitlab.com", "g/p", 1, PATCH)["a.rs"],
            "UNVIEWED"
        );
        assert!(set(home, "gitlab.com", "g/p", 1, "nope.rs", true, PATCH).is_err());
        assert_eq!(
            marks(home, "gitlab.com", "g/p", 2, PATCH)["a.rs"],
            "UNVIEWED"
        );
    }
}
