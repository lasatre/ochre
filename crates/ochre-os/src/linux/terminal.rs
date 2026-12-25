//! The terminal programs of Linux: which one the user has, and how each opens a folder or runs a
//! program. There is no standard for either.

use std::path::{Path, PathBuf};

use super::entries::Dirs;

/// How a terminal is told its folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Folder {
    /// One argument, `--working-directory=/x`.
    Joined(&'static str),
    /// Two arguments, `--workdir /x`.
    Split(&'static str),
    /// It opens where it is started.
    Inherited,
}

#[derive(Debug)]
struct Kind {
    /// The command, and the names it has as a flatpak.
    commands: &'static [&'static str],
    /// Arguments that always come first.
    first: &'static [&'static str],
    folder: Folder,
    /// What comes before a program to run and its arguments.
    run: &'static [&'static str],
}

const fn kind(
    commands: &'static [&'static str],
    first: &'static [&'static str],
    folder: Folder,
    run: &'static [&'static str],
) -> Kind {
    Kind {
        commands,
        first,
        folder,
        run,
    }
}

const WORKING_DIRECTORY: Folder = Folder::Joined("--working-directory=");

/// The ones a user picks and installs come before those a desktop brings, and the old ones that
/// come along with other packages last.
const KINDS: [Kind; 20] = [
    kind(
        &["ghostty", "com.mitchellh.ghostty"],
        &[],
        WORKING_DIRECTORY,
        &["-e"],
    ),
    kind(&["kitty"], &[], Folder::Split("--directory"), &[]),
    kind(
        &["wezterm", "org.wezfurlong.wezterm"],
        &["start"],
        Folder::Split("--cwd"),
        &["--"],
    ),
    kind(
        &["alacritty"],
        &[],
        Folder::Split("--working-directory"),
        &["-e"],
    ),
    kind(&["foot"], &[], WORKING_DIRECTORY, &[]),
    kind(
        &["ptyxis", "app.devsuite.Ptyxis"],
        &["--new-window"],
        WORKING_DIRECTORY,
        &["--"],
    ),
    kind(&["gnome-terminal"], &[], WORKING_DIRECTORY, &["--"]),
    kind(&["kgx", "gnome-console"], &[], WORKING_DIRECTORY, &["--"]),
    kind(&["konsole"], &[], Folder::Split("--workdir"), &["-e"]),
    kind(&["cosmic-term"], &[], Folder::Inherited, &["--"]),
    kind(&["xfce4-terminal"], &[], WORKING_DIRECTORY, &["-x"]),
    kind(&["mate-terminal"], &[], WORKING_DIRECTORY, &["-x"]),
    kind(&["tilix"], &[], WORKING_DIRECTORY, &["-e"]),
    kind(&["terminator"], &[], WORKING_DIRECTORY, &["-x"]),
    kind(&["qterminal"], &[], Folder::Split("--workdir"), &["-e"]),
    kind(&["lxterminal"], &[], WORKING_DIRECTORY, &["-e"]),
    kind(&["urxvt"], &[], Folder::Split("-cd"), &["-e"]),
    kind(&["st"], &[], Folder::Inherited, &["-e"]),
    kind(&["uxterm"], &[], Folder::Inherited, &["-e"]),
    kind(&["xterm"], &[], Folder::Inherited, &["-e"]),
];

/// The desktops' own terminals, which win over others there.
const OF_DESKTOP: [(&str, &[&str]); 5] = [
    ("gnome", &["ptyxis", "gnome-terminal", "kgx"]),
    ("kde", &["konsole"]),
    ("xfce", &["xfce4-terminal"]),
    ("mate", &["mate-terminal"]),
    ("cosmic", &["cosmic-term"]),
];

#[derive(Clone, Debug)]
pub(crate) struct Terminal {
    pub program: PathBuf,
    kind: &'static Kind,
}

/// Debian wraps some for its `x-terminal-emulator` link: `gnome-terminal.wrapper`.
fn kind_of(program: &Path) -> Option<&'static Kind> {
    let name = program.file_name()?.to_string_lossy().into_owned();
    let name = name.strip_suffix(".wrapper").unwrap_or(&name);
    KINDS.iter().find(|k| k.commands.contains(&name))
}

/// The user's terminal: the one `TERMINAL` names, the one the system is set to, the desktop's
/// own, or any there is.
pub(crate) fn find(dirs: &Dirs) -> Option<Terminal> {
    find_with(std::env::var("TERMINAL").ok().as_deref(), dirs)
}

fn find_with(named: Option<&str>, dirs: &Dirs) -> Option<Terminal> {
    let known = |program: PathBuf| kind_of(&program).map(|kind| Terminal { program, kind });
    let command = |name: &str| dirs.find_program(name).and_then(known);
    if let Some(terminal) = named.filter(|n| !n.is_empty()).and_then(command) {
        return Some(terminal);
    }
    let system = dirs
        .find_program("x-terminal-emulator")
        .and_then(|link| std::fs::canonicalize(link).ok())
        .and_then(|real| command(kind_of(&real)?.commands[0]));
    if system.is_some() {
        return system;
    }
    let own = OF_DESKTOP
        .iter()
        .filter(|(desktop, _)| dirs.desktops.iter().any(|d| d == desktop))
        .flat_map(|(_, names)| *names)
        .find_map(|name| command(name));
    own.or_else(|| {
        KINDS
            .iter()
            .flat_map(|k| k.commands)
            .find_map(|name| command(name))
    })
}

impl Terminal {
    pub(crate) fn of(program: &Path) -> Option<Self> {
        Some(Self {
            program: program.to_path_buf(),
            kind: kind_of(program)?,
        })
    }

    /// The arguments that open `folder`. Start it there too.
    pub(crate) fn in_folder(&self, folder: &str) -> Vec<String> {
        let mut args: Vec<String> = self.kind.first.iter().map(|a| (*a).to_owned()).collect();
        match self.kind.folder {
            Folder::Joined(flag) => args.push(format!("{flag}{folder}")),
            Folder::Split(flag) => args.extend([flag.to_owned(), folder.to_owned()]),
            Folder::Inherited => {}
        }
        args
    }

    /// The arguments that run a program in it.
    pub(crate) fn running(&self, folder: &str, program: &Path, args: &[String]) -> Vec<String> {
        let mut out = self.in_folder(folder);
        out.extend(self.kind.run.iter().map(|a| (*a).to_owned()));
        out.push(program.to_string_lossy().into_owned());
        out.extend(args.iter().cloned());
        out
    }
}

/// Programs without a window of their own that have no desktop entry to say so.
const TEXT_PROGRAMS: [&str; 22] = [
    "vim", "nvim", "vi", "nano", "hx", "helix", "micro", "kak", "ne", "joe", "mcedit", "mc", "nnn",
    "lf", "yazi", "ranger", "vifm", "lazygit", "tig", "gitui", "htop", "btop",
];

/// Whether `program` has to run in a terminal.
pub(crate) fn needed_by(program: &Path, dirs: &Dirs) -> bool {
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    TEXT_PROGRAMS.contains(&&*name)
        || super::entries::of_program(program, dirs).is_some_and(|e| e.terminal)
}

#[cfg(test)]
mod tests {
    use super::super::entries::testing::Desk;
    use super::*;

    fn name(terminal: Option<Terminal>) -> String {
        terminal
            .and_then(|t| Some(t.program.file_name()?.to_string_lossy().into_owned()))
            .unwrap_or_default()
    }

    #[test]
    fn the_users_terminal_wins_then_the_systems_then_the_desktops() {
        let desk = Desk::new();
        assert_eq!(name(find_with(None, &desk.dirs)), "");
        desk.program("bin/xterm");
        desk.program("bin/kitty");
        assert_eq!(name(find_with(None, &desk.dirs)), "kitty");
        desk.program("bin/gnome-terminal");
        assert_eq!(name(find_with(None, &desk.dirs)), "gnome-terminal");
        let wrapper = desk.program("lib/xterm.wrapper");
        let link = desk.dir.path().join("bin/x-terminal-emulator");
        std::os::unix::fs::symlink(wrapper, link).expect("link");
        assert_eq!(name(find_with(None, &desk.dirs)), "xterm");
        assert_eq!(name(find_with(Some("kitty"), &desk.dirs)), "kitty");
        // One Ochre cannot give a folder to is not used.
        desk.program("bin/odd");
        assert_eq!(name(find_with(Some("odd"), &desk.dirs)), "xterm");
    }

    #[test]
    fn each_gets_its_folder_and_program_its_own_way() {
        let of = |n: &str| Terminal::of(Path::new(n)).expect("known");
        let folder = "/a b";
        assert_eq!(
            of("/x/gnome-terminal").in_folder(folder),
            ["--working-directory=/a b"]
        );
        assert_eq!(of("/x/xterm").in_folder(folder), [""; 0]);
        let args = ["/a b/c".to_owned()];
        let vim = Path::new("/bin/vim");
        assert_eq!(
            of("wezterm").running(folder, vim, &args),
            ["start", "--cwd", folder, "--", "/bin/vim", "/a b/c"]
        );
        assert_eq!(
            of("kitty").running(folder, vim, &args),
            ["--directory", folder, "/bin/vim", "/a b/c"]
        );
    }

    #[test]
    fn text_programs_are_known_by_name_or_by_their_entry() {
        let desk = Desk::new();
        let own = desk.program("bin/mytool");
        assert!(!needed_by(&own, &desk.dirs));
        desk.entry("mytool", "Name=T\nExec=mytool %f\nTerminal=true");
        assert!(needed_by(&own, &desk.dirs));
        assert!(needed_by(Path::new("/usr/bin/nvim"), &desk.dirs));
    }
}
