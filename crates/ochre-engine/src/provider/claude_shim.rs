//! Claude Code installed by npm, pnpm or WinGet on Windows is a `.cmd` launcher. A batch file
//! cannot take an argument with a line break, which every session's system prompt has, and passing
//! arguments through `cmd.exe` would let their text be read as commands. So the launcher is never
//! run: this finds the program it stands for, which then gets its arguments as they are (T3's
//! `ClaudeExecutable.ts`).

use std::path::{Path, PathBuf};
use tokio::process::Command;

const NATIVE_ENTRY: &str = r"node_modules\@anthropic-ai\claude-code\bin\claude.exe";
const SCRIPT_ENTRY: &str = r"node_modules\@anthropic-ai\claude-code\cli.js";
const WINGET_ENTRY: &str =
    r"..\Packages\Anthropic.ClaudeCode_Microsoft.Winget.Source_8wekyb3d8bbwe\claude.exe";

/// A command that runs the Claude Code installed at `binary`. A launcher that names no program
/// this knows is run itself, which works only for arguments a batch file can take.
pub fn command(binary: &Path) -> Command {
    let Some(entry) = is_launcher(binary).then(|| entry_of(binary)).flatten() else {
        return Command::new(binary);
    };
    if !is_script(&entry) {
        return Command::new(entry);
    }
    let beside = binary.with_file_name("node.exe");
    let node = if beside.is_file() {
        beside
    } else {
        which::which("node").unwrap_or_else(|_| "node".into())
    };
    let mut cmd = Command::new(node);
    cmd.arg(entry);
    cmd
}

/// Why `binary` did not start, for a launcher whose program is unknown.
pub fn spawn_error(binary: &Path, error: std::io::Error) -> std::io::Error {
    if error.kind() == std::io::ErrorKind::InvalidInput && is_launcher(binary) {
        return std::io::Error::other(
            "it is a script that does not say which program it runs. Set the path of claude.exe in Settings",
        );
    }
    error
}

fn has_extension(path: &Path, any_of: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| any_of.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn is_launcher(path: &Path) -> bool {
    cfg!(windows) && has_extension(path, &["cmd", "bat"])
}

fn is_script(path: &Path) -> bool {
    has_extension(path, &["js", "mjs", "cjs"])
}

fn entry_of(launcher: &Path) -> Option<PathBuf> {
    let dir = launcher.parent()?;
    let text = std::fs::read(launcher).ok()?;
    let named = launcher_target(&String::from_utf8_lossy(&text)).map(|t| dir.join(t));
    if let Some(named) = named.filter(|n| n.is_file()) {
        return Some(named);
    }
    // Global npm keeps every package in one folder, so only a launcher called `claude` may stand
    // for the stock package beside it.
    launcher
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("claude"))
        .then_some([NATIVE_ENTRY, SCRIPT_ENTRY, WINGET_ENTRY])
        .into_iter()
        .flatten()
        .map(|entry| dir.join(entry))
        .find(|entry| entry.is_file())
}

/// The program a launcher runs, relative to its folder: Claude Code's own executable, or a script
/// given to Node.js. npm writes `"%_prog%"  "%dp0%\<target>" %*` and pnpm
/// `node  "%~dp0\<target>" %*`, or the executable alone.
fn launcher_target(text: &str) -> Option<&str> {
    text.lines().find_map(|line| {
        let line = line.trim().trim_start_matches('@');
        let call = line.strip_suffix("%*")?.trim_end().strip_suffix('"')?;
        let (program, target) = call.rsplit_once('"')?;
        let target = target
            .strip_prefix(r"%~dp0\")
            .or_else(|| target.strip_prefix(r"%dp0%\"))
            .filter(|t| !t.contains('%'))?;
        let program = program.trim().trim_end_matches('"');
        let runs_node = program.ends_with("%_prog%")
            || Path::new(program.rsplit(['"', '\\', '/', ' ']).next()?)
                .file_stem()
                .is_some_and(|s| s.eq_ignore_ascii_case("node"));
        let native = program.is_empty() && target.to_ascii_lowercase().ends_with(NATIVE_ENTRY);
        (native || (runs_node && is_script(Path::new(target)))).then_some(target)
    })
}

#[cfg(all(test, windows))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    const NPM_NATIVE: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n";
    const NPM_SCRIPT: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@acme\\wrap\\cli.js\" %*\r\n";
    const PNPM_NATIVE: &str = "@SETLOCAL\r\n@\"%~dp0\\..\\global\\v11\\ab12\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"  %*\r\n";
    const PNPM_SCRIPT: &str = "@SETLOCAL\r\n@IF NOT DEFINED NODE_PATH (\r\n  @SET \"NODE_PATH=C:\\x\"\r\n)\r\n@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\global\\5\\node_modules\\@acme\\wrap\\cli.mjs\" %*\r\n) ELSE (\r\n  @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n  node  \"%~dp0\\global\\5\\node_modules\\@acme\\wrap\\cli.mjs\" %*\r\n)\r\n";

    #[test]
    fn launchers_name_their_program() {
        assert_eq!(launcher_target(NPM_NATIVE), Some(NATIVE_ENTRY));
        assert_eq!(
            launcher_target(NPM_SCRIPT),
            Some(r"node_modules\@acme\wrap\cli.js")
        );
        assert_eq!(
            launcher_target(PNPM_NATIVE),
            Some(r"..\global\v11\ab12\node_modules\@anthropic-ai\claude-code\bin\claude.exe")
        );
        assert_eq!(
            launcher_target(PNPM_SCRIPT),
            Some(r"global\5\node_modules\@acme\wrap\cli.mjs")
        );
        // A hand-written wrapper, another program, and a path with a variable in it.
        for other in [
            "@echo off\r\nset X=1\r\nclaude %*\r\n",
            "@\"%~dp0\\tools\\other.exe\" %*\r\n",
            "@python \"%~dp0\\claude.js\" %*\r\n",
            "@node \"%~dp0\\%X%\\claude.js\" %*\r\n",
        ] {
            assert_eq!(launcher_target(other), None, "{other}");
        }
    }

    #[test]
    fn only_a_claude_launcher_stands_for_the_stock_package() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join(NATIVE_ENTRY);
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(&entry, "").unwrap();
        for name in ["claude.cmd", "other.cmd"] {
            std::fs::write(dir.path().join(name), "@echo off\r\n").unwrap();
        }
        assert_eq!(entry_of(&dir.path().join("claude.cmd")), Some(entry));
        assert_eq!(entry_of(&dir.path().join("other.cmd")), None);
    }

    /// Text that `cmd.exe` would act on reaches a script's `argv` unchanged.
    #[tokio::test]
    async fn a_script_launcher_passes_hostile_arguments_as_they_are() {
        if which::which("node").is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join(r"node_modules\@acme\wrap\cli.js");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(
            &script,
            "process.stdout.write(JSON.stringify(process.argv.slice(2)))",
        )
        .unwrap();
        let launcher = dir.path().join("wrap.cmd");
        std::fs::write(&launcher, NPM_SCRIPT).unwrap();
        let args = [
            "two\nlines\r\nand three",
            "\" & echo pwned > pwned.txt & \"",
            "%PATH% %CD% !X! ^& | < > ( )",
            "{\"a\":\"b \\\" c\"}\\",
            "",
        ];
        let out = command(&launcher)
            .args(args)
            .current_dir(dir.path())
            .output()
            .await
            .unwrap();
        let got: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(got, args);
        assert!(!dir.path().join("pwned.txt").exists());
    }
}
