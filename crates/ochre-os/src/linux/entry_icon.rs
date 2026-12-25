//! The icon in Ochre's own desktop entry. Docks and menus show it, not the window's.

use std::path::{Path, PathBuf};

const KEY: &str = "Icon=";

/// The entry with another icon (None: the installed one by its name), or None when nothing
/// changes: another program's entry, or an icon the user picked, stays.
fn changed(entry: &str, program: &Path, ours: &Path, icon: Option<&Path>) -> Option<String> {
    let program = program.to_string_lossy().replace('\\', "\\\\");
    let has = |line: &str| entry.lines().any(|l| l == line);
    if !has(crate::ENTRY_MARK) || !has(&format!("TryExec={program}")) {
        return None;
    }
    let now = entry.lines().find_map(|l| l.strip_prefix(KEY))?;
    if now != crate::APP_ID && Path::new(now).parent() != Some(ours) {
        return None;
    }
    let want = icon.map_or(crate::APP_ID.into(), |icon| icon.to_string_lossy());
    (now != want)
        .then(|| entry.replacen(&format!("\n{KEY}{now}\n"), &format!("\n{KEY}{want}\n"), 1))
}

fn entry() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|set| set.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
    Some(data.join(format!("applications/{}.desktop", crate::APP_ID)))
}

pub(crate) fn set(ours: &Path, icon: Option<&Path>) -> Result<(), String> {
    let program = crate::clean_env::stable_exe().map_err(|error| error.to_string())?;
    let Some(file) = entry() else { return Ok(()) };
    let Ok(text) = std::fs::read_to_string(&file) else {
        return Ok(());
    };
    let Some(text) = changed(&text, &program, ours, icon) else {
        return Ok(());
    };
    let new = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&new, text)
        .and_then(|()| std::fs::rename(&new, &file))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_icon_of_its_own_entry_changes() {
        let entry = |icon: &str, program: &str, mark: &str| {
            format!("[Desktop Entry]\nTryExec={program}\nIcon={icon}\nName=Ochre\n{mark}\n")
        };
        let (mark, exe) = (crate::ENTRY_MARK, "/home/me/Ochre.AppImage");
        let set = |text: &str, icon: Option<&str>| {
            changed(
                text,
                exe.as_ref(),
                "/data/app-icon".as_ref(),
                icon.map(Path::new),
            )
        };
        let shipped = entry(crate::APP_ID, exe, mark);
        let (old, new) = ("/data/app-icon/a.png", "/data/app-icon/b.png");
        let themed = entry(new, exe, mark);
        assert_eq!(set(&shipped, Some(new)), Some(themed.clone()));
        assert_eq!(set(&entry(old, exe, mark), Some(new)), Some(themed.clone()));
        assert_eq!(set(&themed, None), Some(shipped.clone()));
        for (text, icon) in [
            (themed.clone(), Some(new)),
            (shipped, None),
            (entry("/pictures/mine.png", exe, mark), Some(new)),
            (entry("/pictures/mine.png", exe, mark), None),
            (entry(crate::APP_ID, "/other/ochre", mark), Some(new)),
            (entry(crate::APP_ID, exe, "X-Mine=true"), Some(new)),
        ] {
            assert_eq!(set(&text, icon), None, "{text}");
        }
    }
}
