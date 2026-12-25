//! Where Linux keeps editors that are not on `PATH`: the user's own folders, snaps, flatpaks,
//! JetBrains Toolbox and `/opt`.

use std::path::{Path, PathBuf};

use crate::editors::Editor;

/// The folders of programs: those of `PATH`, then the usual ones. A desktop starts programs with
/// a shorter `PATH` than a shell has, a service with a shorter one still.
pub(crate) fn folders(home: &Path) -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut out: Vec<PathBuf> = std::env::split_paths(&path).collect();
    out.extend([
        home.join(".local/bin"),
        home.join("bin"),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
        "/bin".into(),
        "/snap/bin".into(),
        "/var/lib/snapd/snap/bin".into(),
        home.join(".local/share/flatpak/exports/bin"),
        "/var/lib/flatpak/exports/bin".into(),
    ]);
    let mut seen = std::collections::HashSet::new();
    out.retain(|d| d.is_absolute() && seen.insert(d.clone()));
    out
}

/// The names snaps and flatpaks give an editor.
fn other_names(id: &str) -> &'static [&'static str] {
    match id {
        "vscode" => &["com.visualstudio.code"],
        "vscode-insiders" => &["com.visualstudio.code.insiders"],
        "vscodium" => &["com.vscodium.codium"],
        "zed" => &["dev.zed.Zed"],
        "idea" => &[
            "intellij-idea-ultimate",
            "intellij-idea-community",
            "com.jetbrains.IntelliJ-IDEA-Ultimate",
            "com.jetbrains.IntelliJ-IDEA-Community",
        ],
        "clion" => &["com.jetbrains.CLion"],
        "datagrip" => &["com.jetbrains.DataGrip"],
        "goland" => &["com.jetbrains.GoLand"],
        "phpstorm" => &["com.jetbrains.PhpStorm"],
        "pycharm" => &[
            "pycharm-professional",
            "pycharm-community",
            "com.jetbrains.PyCharm-Professional",
            "com.jetbrains.PyCharm-Community",
        ],
        "rider" => &["com.jetbrains.Rider"],
        "rubymine" => &["com.jetbrains.RubyMine"],
        "rustrover" => &["com.jetbrains.RustRover"],
        "webstorm" => &["com.jetbrains.WebStorm"],
        _ => &[],
    }
}

/// Files that may be the editor, the likeliest first. `root` is `/` but in tests.
pub(crate) fn candidates(
    editor: &Editor,
    home: &Path,
    path: &[PathBuf],
    root: &Path,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for name in editor.commands.iter().chain(other_names(editor.id)) {
        out.extend(path.iter().map(|d| d.join(name)));
    }
    let toolbox = home.join(".local/share/JetBrains/Toolbox");
    let scripts = toolbox.join("scripts");
    let command = editor.commands[0];
    out.push(scripts.join(command));
    if editor.id == "zed" {
        out.push(home.join(".local/zed.app/bin/zed"));
    }
    // `code` in `/usr/share/code/bin`, `idea.sh` in `/opt/idea-IU-251/bin`.
    let mut installs = vec![root.join("usr/share").join(command)];
    for dir in [root.join("opt"), toolbox.join("apps")] {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        // The highest version first.
        found.sort_by(|a, b| b.cmp(a));
        installs.extend(found);
    }
    for install in installs {
        let bin = install.join("bin");
        out.push(bin.join(command));
        out.push(bin.join(format!("{command}.sh")));
    }
    out.extend(numbered(&scripts, command));
    out
}

/// Toolbox names a launch script `idea1`, `idea2`, ... while `idea` is taken, and keeps that name
/// after the other install is removed.
fn numbered(scripts: &Path, command: &str) -> Vec<PathBuf> {
    let mut found: Vec<(usize, String)> = std::fs::read_dir(scripts)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| {
            name.strip_prefix(command)
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|name| (name.len(), name))
        .collect();
    found.sort();
    found.into_iter().map(|(_, n)| scripts.join(n)).collect()
}

/// `zed` is also the event daemon of ZFS, which would take a path for a wrong argument.
pub(crate) fn is_zfs_daemon(program: &Path) -> bool {
    if program.file_name().is_none_or(|n| n != "zed") {
        return false;
    }
    let real = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let Some(bin) = real.parent() else {
        return false;
    };
    if bin.file_name().is_some_and(|n| n == "sbin") {
        return true;
    }
    // The editor's command starts a second program beside it.
    let editor = bin.parent().is_some_and(|p| {
        ["libexec/zed-editor", "lib/zed/zed-editor"]
            .iter()
            .any(|e| p.join(e).exists())
    });
    !editor && Path::new("/etc/zfs/zed.d").exists()
}
