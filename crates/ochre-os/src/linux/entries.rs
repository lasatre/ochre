//! Desktop entries (`*.desktop`): what the programs of the system are called, how they start,
//! which icon they have and what they open.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Where the desktop's files are. Tests bring folders of their own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Dirs {
    pub home: PathBuf,
    /// Holds `applications` and `icons`; the user's own comes first.
    pub data: Vec<PathBuf>,
    /// Holds `mimeapps.list`; the user's own comes first.
    pub config: Vec<PathBuf>,
    /// `XDG_CURRENT_DESKTOP`, lower case.
    pub desktops: Vec<String>,
    pub path: Vec<PathBuf>,
}

impl Dirs {
    pub(crate) fn from_process() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let home = var("HOME").map(PathBuf::from).unwrap_or_default();
        // The specification has relative ones ignored.
        let list = |name: &str, or: &str| -> Vec<PathBuf> {
            std::env::split_paths(&var(name).unwrap_or_else(|| or.into()))
                .filter(|p| p.is_absolute())
                .collect()
        };
        let own = |name: &str, or: &str| {
            var(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(or))
        };
        let mut data = vec![own("XDG_DATA_HOME", ".local/share")];
        data.extend(list("XDG_DATA_DIRS", "/usr/local/share:/usr/share"));
        // A login shell adds these, which a service does not go through.
        data.extend([
            home.join(".local/share/flatpak/exports/share"),
            "/var/lib/flatpak/exports/share".into(),
            "/var/lib/snapd/desktop".into(),
            "/usr/share".into(),
        ]);
        let mut seen = HashSet::new();
        data.retain(|d| seen.insert(d.clone()));
        let mut config = vec![own("XDG_CONFIG_HOME", ".config")];
        config.extend(list("XDG_CONFIG_DIRS", "/etc/xdg"));
        Self {
            data,
            config,
            desktops: var("XDG_CURRENT_DESKTOP")
                .map(|v| {
                    v.to_string_lossy()
                        .split(':')
                        .map(str::to_lowercase)
                        .collect()
                })
                .unwrap_or_default(),
            path: super::editors::folders(&home),
            home,
        }
    }

    pub(crate) fn find_program(&self, name: &str) -> Option<PathBuf> {
        if name.contains('/') {
            return Some(PathBuf::from(name)).filter(|p| is_program(p));
        }
        self.path
            .iter()
            .map(|d| d.join(name))
            .find(|p| is_program(p))
    }
}

pub(crate) fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The keys of an `ini` file's section, as written.
pub(crate) fn section(text: &str, name: &str) -> HashMap<String, String> {
    let mut inside = false;
    let mut out = HashMap::new();
    for line in text.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            inside = header.strip_suffix(']') == Some(name);
        } else if inside
            && !line.starts_with('#')
            && let Some((key, value)) = line.split_once('=')
        {
            out.entry(key.trim().to_owned())
                .or_insert_with(|| value.trim().to_owned());
        }
    }
    out
}

/// The escapes of a string value: `\s`, `\n`, `\t`, `\r` and `\\`.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => out.extend(['\\', other]),
            None => out.push('\\'),
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Entry {
    pub file: PathBuf,
    pub name: String,
    pub icon: Option<String>,
    /// Runs in a terminal.
    pub terminal: bool,
    /// Not for menus: a handler of links, say.
    pub hidden: bool,
    pub categories: Vec<String>,
    exec: Vec<String>,
}

impl Entry {
    pub(crate) fn read(file: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(file).ok()?;
        let keys = section(&text, "Desktop Entry");
        let is = |name: &str| keys.get(name).is_some_and(|v| v == "true");
        // Deleted, as far as the user is concerned.
        if is("Hidden") || keys.get("Type").is_some_and(|t| t != "Application") {
            return None;
        }
        let exec = words(&unescape(keys.get("Exec")?));
        if exec.is_empty() {
            return None;
        }
        Some(Self {
            file: file.to_path_buf(),
            name: local_name(&keys)?,
            icon: keys
                .get("Icon")
                .map(|i| unescape(i))
                .filter(|i| !i.is_empty()),
            terminal: is("Terminal"),
            hidden: is("NoDisplay"),
            categories: keys
                .get("Categories")
                .map(|c| c.split(';').map(str::to_owned).collect())
                .unwrap_or_default(),
            exec,
        })
    }

    /// The program it starts, past an `env NAME=value` in front.
    pub(crate) fn program(&self) -> &str {
        let mut words = self.exec.iter().map(String::as_str);
        let first = words.next().unwrap_or_default();
        if first != "env" && first != "/usr/bin/env" {
            return first;
        }
        words
            .find(|w| !w.contains('=') && !w.starts_with('-'))
            .unwrap_or(first)
    }

    /// The command line that opens `target`, an absolute path.
    pub(crate) fn command(&self, target: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut given = false;
        for word in &self.exec {
            match word.as_str() {
                "%f" | "%F" => {
                    out.push(target.to_owned());
                    given = true;
                }
                "%u" | "%U" => {
                    out.push(file_uri(target));
                    given = true;
                }
                "%i" => {
                    if let Some(icon) = &self.icon {
                        out.extend(["--icon".to_owned(), icon.clone()]);
                    }
                }
                _ => {
                    let word = self.fill(word);
                    if !word.is_empty() {
                        out.push(word);
                    }
                }
            }
        }
        if !given {
            out.push(target.to_owned());
        }
        out
    }

    /// The codes inside a word; the ones for files are only allowed to be words of their own.
    fn fill(&self, word: &str) -> String {
        let mut out = String::new();
        let mut chars = word.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => out.push('%'),
                Some('c') => out.push_str(&self.name),
                Some('k') => out.push_str(&self.file.to_string_lossy()),
                _ => {}
            }
        }
        out
    }
}

/// `Name` in the language of the messages.
fn local_name(keys: &HashMap<String, String>) -> Option<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
        .unwrap_or_default();
    let locale = locale.split(['.', '@']).next().unwrap_or_default();
    let language = locale.split('_').next().unwrap_or_default();
    [locale, language]
        .iter()
        .find_map(|l| keys.get(&format!("Name[{l}]")))
        .or_else(|| keys.get("Name"))
        .map(|n| unescape(n))
        .filter(|n| !n.is_empty())
}

/// The words of an `Exec` line. Double quotes hold one together, and inside them a backslash
/// takes the next character as it is.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if quoted => word.get_or_insert_default().extend(chars.next()),
            c if c.is_whitespace() && !quoted => out.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

/// The `file:` address of an absolute path.
pub(crate) fn file_uri(path: &str) -> String {
    let mut out = String::from("file://");
    for byte in path.bytes() {
        match byte {
            b'/' | b'-' | b'.' | b'_' | b'~' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The file of the entry with this id (`org.gnome.Nautilus.desktop`). A dash in an id may stand
/// for a folder.
pub(crate) fn file_of(id: &str, dirs: &Dirs) -> Option<PathBuf> {
    if id.contains('/') {
        return None;
    }
    let nested = id.replacen('-', "/", 1);
    dirs.data
        .iter()
        .map(|d| d.join("applications"))
        .flat_map(|d| [d.join(id), d.join(&nested)])
        .find(|p| p.is_file())
}

/// Every entry, the user's own in place of the system's with the same id.
fn all(dirs: &Dirs) -> Vec<Entry> {
    fn walk(dir: &Path, prefix: &str, seen: &mut HashSet<String>, out: &mut Vec<Entry>) {
        for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let path = file.path();
            if name.ends_with(".desktop") {
                if seen.insert(format!("{prefix}{name}")) {
                    out.extend(Entry::read(&path));
                }
            } else if prefix.is_empty() && path.is_dir() {
                walk(&path, &format!("{name}-"), seen, out);
            }
        }
    }
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for data in &dirs.data {
        walk(&data.join("applications"), "", &mut seen, &mut out);
    }
    out
}

/// The entry that starts `program`, the one in the menus before a helper of the same program.
pub(crate) fn of_program(program: &Path, dirs: &Dirs) -> Option<Entry> {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let name = program.file_name()?.to_string_lossy().into_owned();
    let wanted = real(program);
    // Every snap's command is a link to the one `snap` program.
    let shared = wanted.file_name().is_some_and(|n| n == "snap");
    let mut found: Vec<Entry> = all(dirs)
        .into_iter()
        .filter(|entry| {
            // Flatpak names the command it exports after the entry.
            if entry.file.file_stem().is_some_and(|s| *s == *name) {
                return true;
            }
            dirs.find_program(entry.program())
                .is_some_and(|p| p == program || (!shared && real(&p) == wanted))
        })
        .collect();
    found.sort_by_key(|entry| {
        let same = entry
            .file
            .file_stem()
            .is_some_and(|s| s.eq_ignore_ascii_case(&name));
        (entry.hidden, !same, entry.file.clone())
    });
    found.into_iter().next()
}

/// The entry that opens things of the type `mime`: the user's choice, the desktop's, or the first
/// installed one that says it can.
pub(crate) fn default_for(mime: &str, dirs: &Dirs) -> Option<Entry> {
    let lists = dirs
        .config
        .iter()
        .cloned()
        .chain(dirs.data.iter().map(|d| d.join("applications")))
        .flat_map(|dir| {
            dirs.desktops
                .iter()
                .map(|d| dir.join(format!("{d}-mimeapps.list")))
                .chain([dir.join("mimeapps.list"), dir.join("defaults.list")])
                .collect::<Vec<_>>()
        });
    let entries = |file: &Path, name: &str| -> Vec<Entry> {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        section(&text, name)
            .get(mime)
            .map(|ids| {
                ids.split(';')
                    .filter_map(|id| Entry::read(&file_of(id.trim(), dirs)?))
                    .collect()
            })
            .unwrap_or_default()
    };
    let chosen = lists
        .flat_map(|file| entries(&file, "Default Applications"))
        .next();
    chosen.or_else(|| {
        let mut able: Vec<Entry> = dirs
            .data
            .iter()
            .flat_map(|d| entries(&d.join("applications/mimeinfo.cache"), "MIME Cache"))
            .collect();
        // Editors say that they open folders too.
        let manager = |e: &Entry| e.categories.iter().any(|c| c == "FileManager");
        able.sort_by_key(|e| mime == FOLDER && !manager(e));
        able.into_iter().next()
    })
}

/// The type of a folder.
pub(crate) const FOLDER: &str = "inode/directory";

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A home folder with `bin` on the path and one data folder.
    pub(crate) struct Desk {
        pub dir: tempfile::TempDir,
        pub dirs: Dirs,
    }

    impl Desk {
        pub(crate) fn new() -> Self {
            let dir = tempfile::tempdir().expect("dir");
            let at = |p: &str| dir.path().join(p);
            let dirs = Dirs {
                home: dir.path().to_path_buf(),
                data: vec![at("data")],
                config: vec![at("config")],
                desktops: vec!["gnome".into()],
                path: vec![at("bin")],
            };
            Self { dir, dirs }
        }

        pub(crate) fn write(&self, path: &str, text: &str) -> PathBuf {
            let path = self.dir.path().join(path);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(&path, text).expect("file");
            path
        }

        pub(crate) fn program(&self, path: &str) -> PathBuf {
            let path = self.write(path, "#!/bin/sh\n");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
            path
        }

        pub(crate) fn entry(&self, id: &str, keys: &str) -> PathBuf {
            self.write(
                &format!("data/applications/{id}.desktop"),
                &format!(
                    "[Desktop Entry]\nType=Application\n{keys}\n[Desktop Action x]\nExec=no\n"
                ),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Desk;
    use super::*;

    #[test]
    fn exec_lines_are_split_and_filled_like_the_specification_says() {
        let desk = Desk::new();
        let odd = "/home/me/a b/ü%20;$x.txt";
        let command = |exec: &str| {
            let file = desk.entry("t", &format!("Name=T\nIcon=t-icon\nExec={exec}"));
            Entry::read(&file).expect("entry").command(odd)
        };
        assert_eq!(command("fm %f"), ["fm", odd]);
        assert_eq!(
            command("fm --new %U"),
            [
                "fm",
                "--new",
                "file:///home/me/a%20b/%C3%BC%2520%3B%24x.txt"
            ]
        );
        assert_eq!(command("fm"), ["fm", odd]);
        assert_eq!(
            command(r#""/opt/My App/fm" --title=%c --half=50%% %i %f"#),
            [
                "/opt/My App/fm",
                "--title=T",
                "--half=50%",
                "--icon",
                "t-icon",
                odd
            ]
        );
        // `\\\\` in the file is one backslash inside quotes.
        assert_eq!(command(r#""a\\\\b" %F"#), [r"a\b", odd]);
        let env = desk.entry("e", "Name=E\nExec=env A=1 B=2 /bin/x %f");
        assert_eq!(Entry::read(&env).expect("entry").program(), "/bin/x");
        let gone = desk.entry("h", "Name=H\nHidden=true\nExec=x");
        assert_eq!(Entry::read(&gone), None);
    }

    #[test]
    fn a_program_is_found_by_its_entry() {
        let desk = Desk::new();
        let code = desk.program("bin/code");
        desk.entry(
            "code-url-handler",
            "Name=Code\nNoDisplay=true\nExec=code --open-url %U",
        );
        desk.entry("code", "Name=Visual Studio Code\nExec=code %F");
        let found = of_program(&code, &desk.dirs).expect("entry");
        assert_eq!(found.name, "Visual Studio Code");
        // Through a link to it.
        let link = desk.dir.path().join("link");
        std::os::unix::fs::symlink(&code, &link).expect("link");
        assert!(of_program(&link, &desk.dirs).is_some());
        let flatpak = desk.program("exports/dev.zed.Zed");
        desk.entry(
            "dev.zed.Zed",
            "Name=Zed\nExec=/usr/bin/flatpak run dev.zed.Zed %U",
        );
        assert_eq!(of_program(&flatpak, &desk.dirs).expect("entry").name, "Zed");
        assert!(of_program(&desk.program("bin/other"), &desk.dirs).is_none());
    }

    #[test]
    fn snaps_are_told_apart_by_their_command() {
        let desk = Desk::new();
        let snap = desk.program("usr/snap");
        for name in ["one", "two"] {
            std::fs::create_dir_all(desk.dir.path().join("bin")).expect("bin");
            let link = desk.dir.path().join("bin").join(name);
            std::os::unix::fs::symlink(&snap, &link).expect("link");
            let exec = format!("Name={name}\nExec=env X=1 {} %U", link.display());
            desk.entry(&format!("{name}_{name}"), &exec);
        }
        let two = desk.dir.path().join("bin/two");
        assert_eq!(of_program(&two, &desk.dirs).expect("entry").name, "two");
    }

    #[test]
    fn the_users_choice_opens_folders_then_the_desktops_then_a_file_manager() {
        let desk = Desk::new();
        for id in ["editor", "files", "thunar", "mine"] {
            let manager = if id == "editor" {
                "Development"
            } else {
                "System;FileManager"
            };
            desk.entry(
                id,
                &format!("Name={id}\nExec={id} %f\nCategories={manager};"),
            );
        }
        let now = || default_for(FOLDER, &desk.dirs).map(|e| e.name);
        assert_eq!(now(), None);
        desk.write(
            "data/applications/mimeinfo.cache",
            "[MIME Cache]\ninode/directory=editor.desktop;files.desktop;\n",
        );
        assert_eq!(now().as_deref(), Some("files"));
        desk.write(
            "data/applications/gnome-mimeapps.list",
            "[Default Applications]\ninode/directory=gone.desktop;thunar.desktop;\n",
        );
        assert_eq!(now().as_deref(), Some("thunar"));
        desk.write(
            "config/mimeapps.list",
            "[Added Associations]\ninode/directory=files.desktop\n[Default Applications]\ninode/directory=mine.desktop\n",
        );
        assert_eq!(now().as_deref(), Some("mine"));
    }
}
