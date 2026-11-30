//! Shell resolution, mirroring the TS terminal service
//! (`apps/server/src/terminal/Manager.ts`): pwsh on PATH, else Windows
//! PowerShell, else cmd on Windows; `$SHELL` else `/bin/sh` elsewhere.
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
            format!("{POWERSHELL_UTF8_SETUP}; {command}; exit $LASTEXITCODE"),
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

fn windows_system_root() -> PathBuf {
    env::var_os("SystemRoot")
        .or_else(|| env::var_os("windir"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Windows"))
}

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
    let _ = program;
    Vec::new()
}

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

#[cfg(unix)]
fn resolve_default_unix() -> ShellCommand {
    let program = env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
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
