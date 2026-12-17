//! "Add to PATH" on this machine (T3's `CliCommandSettingsRow`): whether the app's folder is
//! already on the user's PATH, and appending it.

use std::path::{Path, PathBuf};

fn same(a: &str, b: &Path) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_matches('"')
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    !a.trim().is_empty() && norm(a) == norm(&b.to_string_lossy())
}

/// Whether `dir` is one of the folders in a PATH value (`%VARIABLES%` expanded from the
/// environment).
fn listed(path: &str, dir: &Path) -> bool {
    path.split(';').any(|entry| {
        let expanded = expand(entry);
        same(&expanded, dir)
    })
}

fn expand(entry: &str) -> String {
    let mut out = String::new();
    let mut rest = entry;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) => out.push_str(&value),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

pub(super) fn offer() -> Option<PathBuf> {
    if !cfg!(windows)
        || (cfg!(debug_assertions) && std::env::var_os("OCHRE_NO_CLI_PATH_ROW").is_some())
    {
        return None;
    }
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    if !dir.join("ochre.exe").is_file() {
        return None;
    }
    let process = std::env::var("PATH").unwrap_or_default();
    if listed(&process, &dir) {
        return None;
    }
    if ochre_os::user_path().is_some_and(|user| listed(&user, &dir)) {
        return None;
    }
    Some(dir)
}

pub(super) fn add(dir: &Path) -> Result<(), String> {
    let current = ochre_os::user_path().unwrap_or_default();
    let entry = dir.to_string_lossy().into_owned();
    let next = if current.trim().is_empty() {
        entry
    } else {
        format!("{};{entry}", current.trim_end_matches(';'))
    };
    ochre_os::set_user_path(&next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_entry_matches_ignoring_case_quotes_and_a_trailing_slash() {
        let dir = Path::new(r"C:\Apps\Ochre");
        assert!(listed(r"C:\Windows;c:\apps\ochre\;C:\x", dir));
        assert!(listed(r#""C:\Apps\Ochre""#, dir));
        assert!(!listed(r"C:\Windows;C:\Apps\Other", dir));
        assert!(!listed("", dir));
    }
}
