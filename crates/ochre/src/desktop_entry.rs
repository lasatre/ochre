//! Ochre's own desktop entry on Linux: its place in the menus, its icon, and `ochre://` links. An
//! AppImage has no installer, so its window does this at every start (T3's
//! `DesktopLinuxUrlHandler.ts`); `ochre scheme register` does it for any other build.
//!
//! The file, the window class and the icon have one name, or a dock shows the window without its
//! icon.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Context;
use ochre_engine::clean_env;
use ochre_os::{APP_ID, ENTRY_MARK as MARK};

const SCHEME: &str = "x-scheme-handler/ochre";
/// In the data directory: the user removed the entry, so a start does not bring it back.
const UNWANTED: &str = "no-desktop-entry";
const SVG: &[u8] = include_bytes!("../assets/ochre.svg");
const ICO: &[u8] = include_bytes!("../assets/ochre.ico");

fn folder(variable: &str, below_home: &str) -> anyhow::Result<PathBuf> {
    // The specification has a relative one ignored.
    if let Some(set) = std::env::var_os(variable).map(PathBuf::from)
        && set.is_absolute()
    {
        return Ok(set);
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(below_home))
}

pub fn config_home() -> anyhow::Result<PathBuf> {
    folder("XDG_CONFIG_HOME", ".config")
}

/// Where the user's own entries, icons and defaults are.
pub struct Place {
    pub data: PathBuf,
    pub config: PathBuf,
}

/// The value of an `Exec` key: `program` with `arguments`, and `vars` set for it.
pub fn exec(program: &Path, vars: &[(&str, &str)], arguments: &[String]) -> String {
    let mut words: Vec<String> = Vec::new();
    if !vars.is_empty() {
        words.push("env".to_owned());
        words.extend(
            vars.iter()
                .map(|(name, value)| word(&format!("{name}={value}"))),
        );
    }
    words.push(word(&program.to_string_lossy()));
    words.extend(arguments.iter().map(|a| word(a)));
    words.join(" ")
}

/// One word of it: quoted only when it has to be, since old versions of `xdg-open` look the
/// program up with its quotes (T3's `needsExecQuoting`). The whole value is unescaped once more
/// before that, so a backslash is doubled again.
fn word(value: &str) -> String {
    let value = value.replace('%', "%%");
    if !value.is_empty() && !value.contains(|c| " \t\n\"'\\><~|&;$*?#()`".contains(c)) {
        return value;
    }
    let mut out = String::from("\"");
    for c in value.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out.replace('\\', "\\\\")
}

fn render(program: &Path, vars: &[(&str, &str)], icon: &str) -> String {
    [
        "[Desktop Entry]",
        "Type=Application",
        "Name=Ochre",
        "GenericName=Coding agent workspace",
        "Comment=Run coding agents such as Claude Code and Codex",
        &format!("Exec={} %u", exec(program, vars, &[])),
        // Gone from the menus with the program.
        &format!(
            "TryExec={}",
            program.to_string_lossy().replace('\\', "\\\\")
        ),
        &format!("Icon={icon}"),
        &format!("StartupWMClass={APP_ID}"),
        "StartupNotify=true",
        "Terminal=false",
        "Categories=Development;",
        "Keywords=agent;AI;code;Claude;Codex;MCP;",
        &format!("MimeType={SCHEME};"),
        MARK,
        "",
    ]
    .join("\n")
}

/// The largest picture in the shipped `.ico`, a PNG.
fn png() -> Option<&'static [u8]> {
    let count = usize::from(u16::from_le_bytes(ICO.get(4..6)?.try_into().ok()?));
    let number = |at: usize| -> Option<usize> {
        let bytes = ICO.get(at..at + 4)?.try_into().ok()?;
        usize::try_from(u32::from_le_bytes(bytes)).ok()
    };
    (0..count)
        .filter_map(|i| {
            let (size, start) = (number(6 + 16 * i + 8)?, number(6 + 16 * i + 12)?);
            ICO.get(start..start + size)
        })
        .filter(|picture| picture.starts_with(b"\x89PNG"))
        .max_by_key(|picture| picture.len())
}

/// Writes the file when it says something else; a reader never sees half of it.
fn write(path: &Path, content: &[u8]) -> anyhow::Result<bool> {
    if std::fs::read(path).is_ok_and(|now| now == content) {
        return Ok(false);
    }
    let parent = path.parent().context("no folder")?;
    std::fs::create_dir_all(parent).with_context(|| parent.display().to_string())?;
    let new = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&new, content).with_context(|| new.display().to_string())?;
    std::fs::rename(&new, path).with_context(|| path.display().to_string())?;
    Ok(true)
}

impl Place {
    pub fn from_env() -> anyhow::Result<Self> {
        Ok(Self {
            data: folder("XDG_DATA_HOME", ".local/share")?,
            config: config_home()?,
        })
    }

    fn file(&self) -> PathBuf {
        self.data
            .join("applications")
            .join(format!("{APP_ID}.desktop"))
    }

    fn icons(&self) -> [PathBuf; 2] {
        let theme = self.data.join("icons/hicolor");
        [
            theme.join(format!("scalable/apps/{APP_ID}.svg")),
            theme.join(format!("256x256/apps/{APP_ID}.png")),
        ]
    }

    /// Runs one of the desktop's own tools on these folders. They are helpers: a system without
    /// one still reads the entry. Whether it ran and succeeded.
    fn tool(&self, name: &str, args: &[&str]) -> bool {
        let mut command = Command::new(name);
        clean_env::apply(&mut command);
        let child = command
            .args(args)
            .env("XDG_DATA_HOME", &self.data)
            .env("XDG_CONFIG_HOME", &self.config)
            // On a desktop it does not know, `xdg-mime` asks the X server, which starts one
            // under Wayland (T3's launcher).
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { return false };
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                return status.success();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        false
    }

    fn refresh(&self) {
        let applications = self.data.join("applications");
        self.tool(
            "update-desktop-database",
            &[&applications.to_string_lossy()],
        );
        let theme = self.data.join("icons/hicolor");
        // Without a cache the icons are read as they are, and a new cache would hide later ones.
        if theme.join("icon-theme.cache").exists() {
            self.tool(
                "gtk-update-icon-cache",
                &["-f", "-t", &theme.to_string_lossy()],
            );
        }
    }

    /// The icon the window gave Ochre's own entry to match the theme, while its file is there.
    fn themed_icon(&self) -> Option<String> {
        let entry = std::fs::read_to_string(self.file()).ok()?;
        entry.lines().find(|line| *line == MARK)?;
        let icon = entry.lines().find_map(|line| line.strip_prefix("Icon="))?;
        let file = Path::new(icon);
        (file.is_absolute() && file.is_file()).then(|| icon.to_owned())
    }

    /// Puts the entry and the icon in place and makes Ochre open `ochre://` links. Whether
    /// anything changed.
    pub fn install(&self, program: &Path, vars: &[(&str, &str)]) -> anyhow::Result<bool> {
        let [svg, picture] = self.icons();
        let mut changed = write(&svg, SVG)?;
        if let Some(png) = png() {
            changed |= write(&picture, png)?;
        }
        let icon = self.themed_icon().unwrap_or_else(|| APP_ID.to_owned());
        changed |= write(&self.file(), render(program, vars, &icon).as_bytes())?;
        if changed {
            self.refresh();
            let entry = format!("{APP_ID}.desktop");
            if !self.tool("xdg-mime", &["default", &entry, SCHEME]) {
                // The entry says that it takes the links, which is enough while no other does.
                tracing::warn!("xdg-mime did not make Ochre the default for ochre:// links");
            }
        }
        Ok(changed)
    }

    /// Whether there was one to remove.
    pub fn remove(&self) -> anyhow::Result<bool> {
        let file = self.file();
        let ours = std::fs::read_to_string(&file).is_ok_and(|t| t.lines().any(|l| l == MARK));
        if !ours {
            return Ok(false);
        }
        std::fs::remove_file(&file).with_context(|| file.display().to_string())?;
        for icon in self.icons() {
            let _ = std::fs::remove_file(icon);
        }
        for list in [
            self.config.join("mimeapps.list"),
            self.data.join("applications/mimeapps.list"),
        ] {
            if let Ok(text) = std::fs::read_to_string(&list) {
                let kept = without_links(&text);
                if kept != text {
                    write(&list, kept.as_bytes())?;
                }
            }
        }
        self.refresh();
        Ok(true)
    }
}

/// The list of defaults without Ochre as the one for its links.
fn without_links(list: &str) -> String {
    let ours = format!("{APP_ID}.desktop");
    let mut out = String::with_capacity(list.len());
    for line in list.split_inclusive('\n') {
        let Some(ids) = line.strip_prefix(SCHEME).and_then(|l| l.strip_prefix('=')) else {
            out.push_str(line);
            continue;
        };
        let others: Vec<&str> = ids
            .trim()
            .split(';')
            .filter(|id| !id.is_empty() && *id != ours)
            .collect();
        if !others.is_empty() {
            out.push_str(&format!("{SCHEME}={};\n", others.join(";")));
        }
    }
    out
}

/// `ochre scheme register`.
pub fn register(home: &Path, program: &Path) -> anyhow::Result<PathBuf> {
    let _ = std::fs::remove_file(home.join(UNWANTED));
    let place = Place::from_env()?;
    place.install(program, &clean_env::stable_exe_vars())?;
    Ok(place.file())
}

/// `ochre scheme unregister`.
pub fn unregister(home: &Path) -> anyhow::Result<bool> {
    let removed = Place::from_env()?.remove()?;
    if clean_env::is_image() {
        std::fs::create_dir_all(home)?;
        std::fs::write(home.join(UNWANTED), "")?;
    }
    Ok(removed)
}

/// The window of an AppImage opens: the entry follows the file when it was moved or updated.
pub fn keep_current(home: &Path) {
    if !clean_env::is_image() || home.join(UNWANTED).exists() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("ochre-desktop-entry".into())
        .spawn(|| {
            let installed = clean_env::stable_exe()
                .map_err(anyhow::Error::from)
                .and_then(|program| {
                    Place::from_env()?.install(&program, &clean_env::stable_exe_vars())
                });
            if let Err(error) = installed {
                tracing::warn!(error = %format!("{error:#}"), "could not add Ochre to the menus");
            }
        });
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn place(dir: &Path) -> Place {
        Place {
            data: dir.join("data"),
            config: dir.join("config"),
        }
    }

    #[test]
    fn a_program_path_survives_both_readings_of_the_exec_key() {
        let plain = Path::new("/home/me/Ochre.AppImage");
        assert_eq!(exec(plain, &[], &[]), "/home/me/Ochre.AppImage");
        let odd = Path::new(r#"/a b/$x`"100%\o"#);
        assert_eq!(
            exec(odd, &[("A", "1")], &["--x".into()]),
            r#"env A=1 "/a b/\\$x\\`\\"100%%\\\\o" --x"#
        );
    }

    #[test]
    fn a_start_keeps_the_themes_icon_while_its_file_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let (place, program) = (place(dir.path()), Path::new("/x/Ochre.AppImage"));
        place.install(program, &[]).unwrap();
        let themed = dir.path().join("blue.png");
        std::fs::write(&themed, "").unwrap();
        let line = format!("\nIcon={}\n", themed.display());
        let text = std::fs::read_to_string(place.file()).unwrap();
        let text = text.replace(&format!("\nIcon={APP_ID}\n"), &line);
        std::fs::write(place.file(), text).unwrap();
        assert!(!place.install(program, &[]).unwrap());
        assert!(
            std::fs::read_to_string(place.file())
                .unwrap()
                .contains(&line)
        );
        std::fs::remove_file(&themed).unwrap();
        assert!(place.install(program, &[]).unwrap());
        assert!(
            !std::fs::read_to_string(place.file())
                .unwrap()
                .contains(&line)
        );
    }

    #[test]
    fn the_names_of_file_class_and_icon_are_one() {
        let dir = tempfile::tempdir().unwrap();
        let place = place(dir.path());
        assert!(place.install(Path::new("/x/ochre"), &[]).unwrap());
        assert!(!place.install(Path::new("/x/ochre"), &[]).unwrap());
        let file = place.file();
        assert!(file.ends_with("applications/codes.ochre.desktop.desktop"));
        let text = std::fs::read_to_string(file).unwrap();
        assert!(text.contains("\nIcon=codes.ochre.desktop\nStartupWMClass=codes.ochre.desktop\n"));
        assert!(text.contains("\nExec=/x/ochre %u\n"));
        for icon in place.icons() {
            assert!(icon.metadata().unwrap().len() > 100, "{icon:?}");
        }
        assert!(place.remove().unwrap() && !place.remove().unwrap());
        assert!(place.icons().iter().all(|i| !i.exists()));
    }

    #[test]
    fn an_entry_of_someone_else_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let place = place(dir.path());
        write(&place.file(), b"[Desktop Entry]\nName=Mine\n").unwrap();
        assert!(!place.remove().unwrap());
        assert!(place.file().exists());
    }

    #[test]
    fn only_ochres_own_default_goes() {
        let list = "[Default Applications]\nx-scheme-handler/http=web.desktop\nx-scheme-handler/ochre=codes.ochre.desktop.desktop\n[Added Associations]\nx-scheme-handler/ochre=codes.ochre.desktop.desktop;other.desktop;\n";
        assert_eq!(
            without_links(list),
            "[Default Applications]\nx-scheme-handler/http=web.desktop\n[Added Associations]\nx-scheme-handler/ochre=other.desktop;\n"
        );
    }
}
