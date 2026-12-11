//! `az` as a command (T3's `AzureDevOpsCli.ts` and `azureCliLauncher.ts`): errors classified
//! from what it prints, and on Windows the interpreter behind `az.cmd` run directly, since
//! `cmd.exe` mangles an argument holding a quote or a line break.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::forge::{AZURE_MISSING_TOOL, AZURE_NOT_AUTHENTICATED, ForgeError, ForgeErrorReason};

/// `az` prints at most this much (a page of pull requests with their links).
const MAX_BYTES: usize = 16 << 20;

/// The interpreter a Windows launcher runs: `<install>\python.exe -IBm azure.cli`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Install {
    pub interpreter: PathBuf,
    /// The `AZ_INSTALLER` value the launcher sets, which `az` only reads for its user agent.
    pub installer: &'static str,
}

/// The MSI (`wbin`) and ZIP (`bin`) builds both launch the interpreter beside the install
/// root. `exists` reads the file system, so the layout is testable.
pub fn install_of(launcher: &str, exists: impl Fn(&str) -> bool) -> Option<Install> {
    let lower = launcher.to_ascii_lowercase();
    if !(lower.ends_with(".cmd") || lower.ends_with(".bat")) {
        return None;
    }
    let normal = launcher.replace('/', "\\");
    let mut parts: Vec<&str> = normal.split('\\').collect();
    parts.pop()?;
    let directory = parts.pop()?;
    let installer = match directory.to_ascii_lowercase().as_str() {
        "wbin" => "MSI",
        "bin" => "ZIP",
        _ => return None,
    };
    let root = parts.join("\\");
    // Another tool's `bin\az.cmd` beside a `python.exe` is not the CLI; the CLI ships its own packages.
    if !exists(&format!("{root}\\Lib\\site-packages\\azure\\cli")) {
        return None;
    }
    let interpreter = format!("{root}\\python.exe");
    exists(&interpreter).then(|| Install {
        interpreter: PathBuf::from(interpreter),
        installer,
    })
}

/// How a failure's text reads (T3's `classify`).
pub fn failure(stderr: &str, stdout: &str) -> ForgeError {
    let both = format!("{stderr}\n{stdout}");
    let n = both.to_ascii_lowercase();
    let first = both
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("WARNING"))
        .unwrap_or("Azure DevOps refused the request.")
        .trim_start_matches("ERROR: ")
        .to_owned();
    if n.contains("az devops login")
        || n.contains("az login")
        || n.contains("tf400813")
        || n.contains("authentication")
        || n.contains("not authorized")
    {
        return ForgeError::new(ForgeErrorReason::Unauthenticated, AZURE_NOT_AUTHENTICATED);
    }
    // Usage-limit throttling is TF400733, often without an HTTP status.
    if n.contains("tf400733") || n.contains("rate limit") {
        return ForgeError::new(
            ForgeErrorReason::RateLimited,
            "Azure DevOps API rate limit exceeded.",
        );
    }
    if n.contains("pull request") && (n.contains("not found") || n.contains("does not exist")) {
        return ForgeError::new(
            ForgeErrorReason::NotFound,
            "Azure DevOps pull request was not found.",
        );
    }
    if n.contains("work item") && (n.contains("not found") || n.contains("does not exist")) {
        return ForgeError::new(ForgeErrorReason::NotFound, first);
    }
    if n.contains("tf401019") || n.contains("could not be found") {
        return ForgeError::new(ForgeErrorReason::NotFound, first);
    }
    if n.contains("403") || n.contains("forbidden") || n.contains("tf401027") {
        return ForgeError::new(
            ForgeErrorReason::Forbidden,
            format!("Azure DevOps denied access (HTTP 403: Forbidden). {first}"),
        );
    }
    ForgeError::failed(first)
}

#[derive(Clone, Debug, Default)]
pub struct Az {
    pub binary: Option<PathBuf>,
    pub cwd: PathBuf,
}

/// An option value: `--option=value`, or `--option=@file` when the value is long, multi-line
/// or starts with `@` (az reads the value of `@path` from that file), so no shell or batch
/// launcher ever sees it. The file is removed when the guard drops.
pub struct TextArg {
    pub arg: String,
    file: Option<PathBuf>,
}

impl TextArg {
    pub fn new(option: &str, value: &str) -> std::io::Result<Self> {
        if value.contains(['\n', '\r', '"', '%', '^', '&', '|', '<', '>']) || value.starts_with('@')
        {
            let path = std::env::temp_dir().join(format!(
                "ochre-az-{}-{}.txt",
                std::process::id(),
                uuid::Uuid::now_v7()
            ));
            std::fs::write(&path, value)?;
            Ok(Self {
                arg: format!("{option}=@{}", path.display()),
                file: Some(path),
            })
        } else {
            Ok(Self {
                arg: format!("{option}={value}"),
                file: None,
            })
        }
    }
}

impl Drop for TextArg {
    fn drop(&mut self) {
        if let Some(f) = &self.file {
            let _ = std::fs::remove_file(f);
        }
    }
}

impl Az {
    fn command(&self, args: &[String]) -> Result<Command, ForgeError> {
        let az = self
            .binary
            .as_deref()
            .ok_or_else(|| ForgeError::new(ForgeErrorReason::MissingTool, AZURE_MISSING_TOOL))?;
        let install = if cfg!(windows) {
            install_of(&az.to_string_lossy(), |p| Path::new(p).exists())
        } else {
            None
        };
        let mut c = match &install {
            Some(i) => {
                let mut c = Command::new(&i.interpreter);
                c.args(["-IBm", "azure.cli"])
                    .env("AZ_INSTALLER", i.installer);
                c
            }
            None => Command::new(az),
        };
        c.current_dir(&self.cwd)
            .args(args)
            .env("AZURE_CORE_ONLY_SHOW_ERRORS", "true")
            .env("AZURE_CORE_NO_COLOR", "true")
            .env("AZURE_CORE_COLLECT_TELEMETRY", "false")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        Ok(c)
    }

    /// Runs `az` and returns what it printed.
    pub fn run(&self, args: &[String]) -> Result<String, ForgeError> {
        self.run_with(args, None)
    }

    pub fn run_with(&self, args: &[String], stdin: Option<&str>) -> Result<String, ForgeError> {
        let mut c = self.command(args)?;
        if stdin.is_some() {
            c.stdin(Stdio::piped());
        }
        let mut child = c
            .spawn()
            .map_err(|_| ForgeError::new(ForgeErrorReason::MissingTool, AZURE_MISSING_TOOL))?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let _ = pipe.write_all(text.as_bytes());
        }
        let out = child
            .wait_with_output()
            .map_err(|e| ForgeError::failed(e.to_string()))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.status.success() {
            return Err(failure(&String::from_utf8_lossy(&out.stderr), &stdout));
        }
        if out.stdout.len() > MAX_BYTES {
            return Err(ForgeError::failed(
                "Azure DevOps output was larger than Ochre reads.",
            ));
        }
        Ok(stdout)
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn the_windows_launcher_names_its_interpreter() {
        let exists = |p: &str| {
            [
                "C:\\Program Files\\Microsoft SDKs\\Azure\\CLI2\\Lib\\site-packages\\azure\\cli",
                "C:\\Program Files\\Microsoft SDKs\\Azure\\CLI2\\python.exe",
            ]
            .contains(&p)
        };
        let i = install_of(
            "C:\\Program Files\\Microsoft SDKs\\Azure\\CLI2\\wbin\\az.cmd",
            exists,
        )
        .unwrap();
        assert_eq!(
            i.interpreter,
            PathBuf::from("C:\\Program Files\\Microsoft SDKs\\Azure\\CLI2\\python.exe")
        );
        assert_eq!(i.installer, "MSI");
        assert!(install_of("C:\\tools\\bin\\az.cmd", exists).is_none());
        assert!(install_of("C:\\x\\wbin\\az.exe", exists).is_none());
        assert!(install_of("C:\\Other\\bin\\az.cmd", |_| false).is_none());
        let zip = install_of(
            "C:\\Program Files\\Microsoft SDKs\\Azure\\CLI2\\bin\\az.bat",
            exists,
        )
        .unwrap();
        assert_eq!(zip.installer, "ZIP");
    }

    #[test]
    fn failures_read_as_t3_reasons() {
        let r = |s: &str| failure(s, "").reason;
        assert_eq!(
            r("ERROR: Please run 'az login' to setup account."),
            ForgeErrorReason::Unauthenticated
        );
        assert_eq!(
            r("TF400733: The request has been canceled"),
            ForgeErrorReason::RateLimited
        );
        assert_eq!(
            r("The pull request 99 does not exist"),
            ForgeErrorReason::NotFound
        );
        assert_eq!(
            r("TF401027: You need the GenericContribute permission"),
            ForgeErrorReason::Forbidden
        );
        assert_eq!(r("something odd"), ForgeErrorReason::Failed);
        assert_eq!(
            failure("WARNING: x\nERROR: odd thing", "").message,
            "odd thing"
        );
    }

    #[test]
    fn a_value_with_a_line_break_goes_in_a_file() {
        let plain = TextArg::new("--title", "Fix it").unwrap();
        assert_eq!(plain.arg, "--title=Fix it");
        let multi = TextArg::new("--description", "a\nb").unwrap();
        let path = multi
            .arg
            .strip_prefix("--description=@")
            .unwrap()
            .to_owned();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\nb");
        drop(multi);
        assert!(!Path::new(&path).exists());
        assert!(
            TextArg::new("--description", "@mention")
                .unwrap()
                .arg
                .contains("=@")
        );
    }
}
