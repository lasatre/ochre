//! Shell resolution, mirroring the TS terminal service
//! (`apps/server/src/terminal/Manager.ts`): pwsh on PATH, else Windows
//! PowerShell, else cmd on Windows; `$SHELL`, else the account's shell elsewhere.
//! PowerShell gets the UTF-8 output-encoding setup so native output survives
//! the OEM code page (the TS `POWERSHELL_UTF8_SETUP` constant).

use std::env;
use std::path::{Path, PathBuf};

/// PowerShell decodes native output with the console code page (often OEM 437),
/// mangling UTF-8; this startup command fixes both directions.
pub(crate) const POWERSHELL_UTF8_SETUP: &str =
    "[Console]::OutputEncoding = $OutputEncoding = [System.Text.UTF8Encoding]::new()";

/// Arguments that make `program` run `command` once and exit with its status.
pub(crate) fn run_args(program: &Path, command: &str) -> Vec<String> {
    let name = file_name_lower(program);
    if name.starts_with("pwsh") || name.starts_with("powershell") {
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-Command".into(),
            // A cmdlet that fails sets only `$?`, and a program that worked before it leaves
            // the exit code at 0 (T3 #54931). On its own line, a last comment does not hide it.
            format!(
                "{POWERSHELL_UTF8_SETUP}; {command}\n$__ochre_ok = $?; if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; if (-not $__ochre_ok) {{ exit 1 }}; exit 0"
            ),
        ]
    } else if name.starts_with("cmd") {
        vec!["/d".into(), "/s".into(), "/c".into(), command.into()]
    } else {
        vec!["-c".into(), command.into()]
    }
}

pub(crate) struct ShellCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

#[cfg(windows)]
fn windows_system_root() -> PathBuf {
    env::var_os("SystemRoot")
        .or_else(|| env::var_os("windir"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Windows"))
}

#[cfg(windows)]
fn windows_powershell_path() -> PathBuf {
    windows_system_root()
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe")
}

/// Per-shell default arguments, copying `shellCandidateFromCommand` in the TS service.
fn default_args_for(program: &Path) -> Vec<String> {
    #[cfg(windows)]
    {
        let name = file_name_lower(program);
        if name == "pwsh.exe" || name == "powershell.exe" {
            return vec![
                "-NoLogo".into(),
                "-NoExit".into(),
                "-Command".into(),
                POWERSHELL_UTF8_SETUP.into(),
            ];
        }
        if name == "bash.exe" || name == "bash" {
            return vec!["--login".into(), "-i".into()];
        }
    }
    // zsh would mark a missing line end at the first prompt (T3).
    #[cfg(unix)]
    if file_name_lower(program) == "zsh" {
        return vec!["-o".into(), "nopromptsp".into()];
    }
    let _ = program;
    Vec::new()
}

#[cfg(windows)]
fn resolve_default_windows() -> ShellCommand {
    // pwsh if on PATH, else Windows PowerShell, else cmd (matches the TS candidate list).
    let candidate = [
        find_on_path("pwsh.exe"),
        Some(windows_powershell_path()).filter(|path| path.is_file()),
        Some(PathBuf::from("powershell.exe")),
        env::var_os("ComSpec").map(PathBuf::from),
        Some(windows_system_root().join("System32").join("cmd.exe")),
    ]
    .into_iter()
    .flatten()
    .next()
    .unwrap_or_else(|| PathBuf::from("cmd.exe"));
    ShellCommand {
        program: candidate,
        args: Vec::new(),
    }
}

/// The user's own shell: `$SHELL`, else the one of their account (a service has no `$SHELL`),
/// else one that is there.
#[cfg(unix)]
fn resolve_default_unix() -> ShellCommand {
    let usable = |path: &PathBuf| {
        use std::os::unix::fs::PermissionsExt as _;
        path.is_absolute()
            && std::fs::metadata(path)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            // An account that may not log in has one of these.
            && !matches!(file_name_lower(path).as_str(), "false" | "true" | "nologin")
    };
    let account = || PathBuf::from(portable_pty::CommandBuilder::new_default_prog().get_shell());
    let program = env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(usable)
        .or_else(|| Some(account()).filter(usable))
        .or_else(|| {
            ["/bin/zsh", "/bin/bash"]
                .map(PathBuf::from)
                .into_iter()
                .find(usable)
        })
        .unwrap_or_else(|| PathBuf::from("/bin/sh"));
    ShellCommand {
        program,
        args: Vec::new(),
    }
}

/// Resolve the shell program and default arguments for a spawn.
///
/// A caller-provided `shell` is used verbatim (with per-shell default arguments
/// unless the caller passes its own `args`).
pub(crate) fn resolve_shell_command(shell: Option<&str>, args: &[String]) -> ShellCommand {
    let resolved = match shell.map(str::trim).filter(|shell| !shell.is_empty()) {
        Some(shell) => {
            let mut program = PathBuf::from(shell);
            // Bare names resolve against PATH; the candidate may also be a full path.
            if !program.is_file()
                && let Some(found) = find_on_path(shell)
            {
                program = found;
            }
            ShellCommand {
                program,
                args: Vec::new(),
            }
        }
        None => {
            #[cfg(windows)]
            {
                resolve_default_windows()
            }
            #[cfg(not(windows))]
            {
                resolve_default_unix()
            }
        }
    };

    let args = if args.is_empty() {
        default_args_for(&resolved.program)
    } else {
        args.to_vec()
    };
    ShellCommand {
        program: resolved.program,
        args,
    }
}

#[cfg(all(test, windows))]
mod run_tests {
    use super::*;

    /// T3 #54931: a cmdlet that fails sets no exit code.
    #[test]
    fn a_powershell_action_that_fails_does_not_exit_with_success() {
        let mut shells = vec![windows_powershell_path()];
        shells.extend(find_on_path("pwsh.exe"));
        for shell in shells {
            let code = |command: &str| {
                std::process::Command::new(&shell)
                    .args(run_args(&shell, command))
                    .stdin(std::process::Stdio::null())
                    .output()
                    .expect("PowerShell runs")
                    .status
                    .code()
            };
            for (command, expected) in [
                ("Get-Item C:/no/such/file", 1),
                ("cmd /c exit 0; Get-Item C:/no/such/file", 1),
                ("cmd /c exit 3", 3),
                ("cmd /c exit 3; Write-Host after", 3),
                ("throw 'no'", 1),
                ("if (", 1),
                ("exit 4", 4),
                ("cmd /c exit 0", 0),
                ("Write-Host fine", 0),
                (
                    "Get-Item C:/no/such/file -ErrorAction SilentlyContinue; Write-Host fine",
                    0,
                ),
                ("Write-Host 'two'\nWrite-Host lines # a comment", 0),
            ] {
                assert_eq!(
                    code(command),
                    Some(expected),
                    "{}: {command}",
                    shell.display()
                );
            }
        }
    }
}
