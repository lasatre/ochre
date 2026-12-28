//! The names in `~/.ssh/config`, to choose from. Only names are taken: what they mean is for
//! `ssh` to say.

use std::path::{Path, PathBuf};

use super::Target;

/// Files read and folders deep at most: an `Include` can lead round in circles.
const FILES: usize = 64;
const DEPTH: usize = 8;
const LARGEST: u64 = 1024 * 1024;

/// The hosts named in the config of the user whose folder `home` is, sorted. Reads files: not for
/// a window's thread.
pub fn hosts(home: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let ssh = home.join(".ssh");
    read(&ssh.join("config"), home, 0, &mut 0, &mut found);
    found.sort_by_key(|name: &String| name.to_ascii_lowercase());
    found.dedup();
    found
}

fn read(file: &Path, home: &Path, depth: usize, files: &mut usize, found: &mut Vec<String>) {
    if depth > DEPTH || *files >= FILES {
        return;
    }
    *files += 1;
    // A pipe or a device would never end.
    if !std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() <= LARGEST) {
        return;
    }
    let Ok(text) = std::fs::read(file) else {
        return;
    };
    for line in String::from_utf8_lossy(&text).lines() {
        let line = line.trim();
        let Some(at) = line.find([' ', '\t', '=']) else {
            continue;
        };
        let (word, rest) = line.split_at(at);
        let rest = rest.trim_start_matches([' ', '\t', '=']);
        if word.eq_ignore_ascii_case("host") {
            let names = words(rest).into_iter();
            // A pattern is no host, and neither is what could not be called anyway.
            found.extend(names.filter(|name| {
                Target::parse(name, "").is_ok_and(|target| target.to_string() == *name)
            }));
        } else if word.eq_ignore_ascii_case("include") {
            for pattern in words(rest) {
                for file in matching(&pattern, home) {
                    read(&file, home, depth + 1, files, found);
                }
            }
        }
    }
}

fn words(text: &str) -> Vec<String> {
    let (mut all, mut word, mut quoted) = (Vec::new(), String::new(), false);
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' | '\t' if !quoted => all.push(std::mem::take(&mut word)),
            '#' if !quoted && word.is_empty() => break,
            _ => word.push(c),
        }
    }
    all.push(word);
    all.retain(|word| !word.is_empty());
    all
}

/// The files an `Include` names; `*` and `?` count in its last part only.
fn matching(pattern: &str, home: &Path) -> Vec<PathBuf> {
    let path = match pattern.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => home.join(".ssh").join(pattern),
    };
    let (Some(folder), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
    else {
        return Vec::new();
    };
    if !name.contains(['*', '?']) {
        return vec![path.clone()];
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|entry| {
            let entry = entry.file_name();
            entry.to_str().is_some_and(|entry| {
                !entry.starts_with('.') && fits(name.as_bytes(), entry.as_bytes())
            })
        })
        .map(|entry| entry.path())
        .collect();
    files.sort();
    files
}

fn fits(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.split_first(), name.split_first()) {
        (None, None) => true,
        (Some((b'*', rest)), _) => {
            fits(rest, name)
                || name
                    .split_first()
                    .is_some_and(|(_, name)| fits(pattern, name))
        }
        (Some((b'?', rest)), Some((_, name))) => fits(rest, name),
        (Some((a, rest)), Some((b, name))) => a == b && fits(rest, name),
        _ => false,
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn names_are_found_also_in_included_files_and_patterns_are_not_hosts() {
        let home = std::env::temp_dir().join(format!("ochre-hosts-{}", uuid::Uuid::new_v4()));
        let ssh = home.join(".ssh");
        std::fs::create_dir_all(ssh.join("more")).unwrap();
        assert!(hosts(&home).is_empty());
        let config = "# mine\nHost laptop  build-1 # the fast one\n  HostName 192.0.2.4\n\
            Host *.example !no web?\nhost=\"quoted\"\nHost -oX=1 a;b me@x\nHostName no\n\
            Include more/*.conf\nInclude config\nMatch host other\n";
        std::fs::write(ssh.join("config"), config).unwrap();
        std::fs::write(ssh.join("more/a.conf"), "Host Attic laptop\n").unwrap();
        std::fs::write(ssh.join("more/a.txt"), "Host not-this\n").unwrap();
        // The keys beside it are never opened.
        std::fs::create_dir(ssh.join("id_ed25519")).unwrap();
        assert_eq!(
            hosts(&home),
            ["Attic", "build-1", "laptop", "me@x", "quoted"]
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
