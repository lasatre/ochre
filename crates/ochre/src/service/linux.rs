//! The background service on Linux: a unit of the systemd user manager, or an XDG autostart entry
//! on a system without systemd. Either one runs the same launcher as the Windows task, which keeps
//! one owner running.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use ochre_engine::clean_env;

use super::{
    Output, Plan, Problem, Runner, ServiceCmd, Status, SystemRunner, launcher_pid,
    launcher_running, same_dir, wait_for_launcher_exit,
};
use crate::desktop_entry;

const UNIT: &str = "ochre.service";
const AUTOSTART: &str = "ochre-service.desktop";
/// Names the data directory in either file; systemd and desktops leave keys with `X-` alone.
const HOME_KEY: &str = "X-Ochre-Home=";
/// What the shell of the install had, which a login does not have to have again.
const PATH_KEY: &str = "Environment=PATH=";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Systemd,
    Autostart,
}

pub struct Manager<'a> {
    pub runner: &'a dyn Runner,
    /// `$XDG_CONFIG_HOME`.
    pub config: PathBuf,
    /// Whether systemd runs this machine.
    pub booted: bool,
    pub stop_timeout: Duration,
    /// Starts the launcher by itself, for a login that has already been.
    pub start: &'a dyn Fn(&Plan) -> anyhow::Result<()>,
}

/// A value in a unit: systemd reads `%` as a specifier and quotes like a shell.
fn quoted(value: &str) -> String {
    let value = value
        .replace('%', "%%")
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!("\"{value}\"")
}

/// An argument of `ExecStart`, where `$` would name a variable too.
fn argument(value: &str) -> String {
    quoted(value).replace('$', "$$")
}

fn arguments(plan: &Plan) -> [String; 5] {
    [
        "__service-launcher".to_owned(),
        "--base-dir".to_owned(),
        plan.home.display().to_string(),
        "--log-file".to_owned(),
        plan.log_path.display().to_string(),
    ]
}

/// The unit. The launcher starts the owner again itself; systemd does the same for the launcher.
pub fn render_unit(plan: &Plan, path: &str, vars: &[(&str, &str)]) -> String {
    let arguments: Vec<String> = arguments(plan).iter().map(|a| argument(a)).collect();
    let mut lines = vec![
        "[Unit]".to_owned(),
        "Description=Ochre background service".to_owned(),
        // Never gives up, as the task of Windows, which tries again each minute.
        "StartLimitIntervalSec=0".to_owned(),
        String::new(),
        "[Service]".to_owned(),
        format!("{HOME_KEY}{}", plan.home.display()),
        // `$` stays as it is in the path of the program.
        format!(
            "ExecStart={} {}",
            quoted(&plan.exe.display().to_string()),
            arguments.join(" ")
        ),
        format!("{PATH_KEY}{}", quoted(path)),
    ];
    for (name, value) in vars {
        lines.push(format!("Environment={name}={}", quoted(value)));
    }
    lines.extend([
        // The launcher ends its owner in order. An AppImage that is mounted has a process beside
        // it that must not be told to stop, or its files are gone first; one that was extracted has
        // a process above it that does not pass the signal on.
        format!(
            "KillMode={}",
            if vars.is_empty() {
                "mixed"
            } else {
                "control-group"
            }
        ),
        "TimeoutStopSec=30".to_owned(),
        // An agent's command that runs out of memory must not take the service with it.
        "OOMPolicy=continue".to_owned(),
        "Restart=always".to_owned(),
        "RestartSec=5".to_owned(),
        String::new(),
        "[Install]".to_owned(),
        "WantedBy=default.target".to_owned(),
        String::new(),
    ]);
    lines.join("\n")
}

/// The autostart entry.
pub fn render_autostart(plan: &Plan, vars: &[(&str, &str)]) -> String {
    let command = desktop_entry::exec(&plan.exe, vars, &arguments(plan));
    [
        "[Desktop Entry]",
        "Type=Application",
        "Name=Ochre background service",
        &format!("Exec={command}"),
        "NoDisplay=true",
        "Terminal=false",
        &format!("{HOME_KEY}{}", plan.home.display()),
        "",
    ]
    .join("\n")
}

fn served(unit: &str) -> Option<&str> {
    unit.lines().find_map(|line| line.strip_prefix(HOME_KEY))
}

/// The unit without what may differ between two shells.
fn comparable(unit: &str) -> Vec<&str> {
    unit.lines().filter(|l| !l.starts_with(PATH_KEY)).collect()
}

impl Manager<'_> {
    fn file(&self, kind: Kind) -> PathBuf {
        match kind {
            Kind::Systemd => self.config.join("systemd/user").join(UNIT),
            Kind::Autostart => self.config.join("autostart").join(AUTOSTART),
        }
    }

    fn installed(&self) -> Option<(Kind, String)> {
        [Kind::Systemd, Kind::Autostart]
            .into_iter()
            .find_map(|kind| Some((kind, std::fs::read_to_string(self.file(kind)).ok()?)))
    }

    fn systemctl(&self, args: &[&str]) -> anyhow::Result<Output> {
        let args: Vec<String> = ["--user"]
            .iter()
            .chain(args)
            .map(|a| (*a).to_owned())
            .collect();
        self.runner
            .run(Path::new("systemctl"), &args)
            .context("running systemctl")
    }

    fn step(&self, step: &str, args: &[&str]) -> anyhow::Result<()> {
        let out = self.systemctl(args)?;
        if out.code != 0 {
            bail!(
                "{step} failed (systemctl exit code {}): {}",
                out.code,
                out.stderr.trim()
            );
        }
        Ok(())
    }

    /// What this system can run a service with.
    fn kind(&self) -> anyhow::Result<Kind> {
        if !self.booted {
            return Ok(Kind::Autostart);
        }
        let reached = self.systemctl(&["show-environment"]);
        if reached.is_ok_and(|out| out.code == 0) {
            return Ok(Kind::Systemd);
        }
        // T3's text.
        bail!(
            "Cannot reach the systemd user manager. Run `systemctl --user status` in a login session of this user, without sudo. If it is missing, install your distribution's support for systemd user sessions."
        )
    }

    fn render(&self, kind: Kind, plan: &Plan) -> String {
        let vars = clean_env::stable_exe_vars();
        match kind {
            Kind::Systemd => {
                let path = std::env::var("PATH").unwrap_or_default();
                render_unit(plan, &path, &vars)
            }
            Kind::Autostart => render_autostart(plan, &vars),
        }
    }

    fn stop(&self, kind: Kind, home: &Path) -> anyhow::Result<()> {
        match kind {
            Kind::Systemd => self.step("stopping the service", &["stop", UNIT])?,
            Kind::Autostart => {
                if let Some(pid) = launcher_pid(home) {
                    ochre_os::terminate(pid);
                }
            }
        }
        if !wait_for_launcher_exit(home, self.stop_timeout) {
            bail!("stopping the installed service timed out");
        }
        Ok(())
    }

    fn launch(&self, kind: Kind, plan: &Plan) -> anyhow::Result<()> {
        match kind {
            Kind::Systemd => self.step("starting the service", &["restart", UNIT]),
            Kind::Autostart => (self.start)(plan),
        }
    }

    pub fn status(&self, plan: &Plan) -> Status {
        let installed = self.installed();
        let kind = installed.as_ref().map_or(Kind::Systemd, |(kind, _)| *kind);
        let unit = installed.map(|(_, unit)| unit);
        let other_base_dir = unit
            .as_deref()
            .and_then(served)
            .filter(|dir| !same_dir(dir, &plan.home))
            .map(str::to_owned);
        let mut problems = Vec::new();
        if unit.is_some() && other_base_dir.is_none() {
            let enabled = kind == Kind::Autostart
                || self
                    .systemctl(&["is-enabled", UNIT])
                    .is_ok_and(|out| out.code == 0);
            if !enabled {
                problems.push(Problem::ServiceDisabled);
            }
            if !launcher_running(&plan.home) {
                problems.push(Problem::ServiceStopped);
            }
        }
        let wanted = self.render(kind, plan);
        Status {
            installed: unit.is_some(),
            current: other_base_dir.is_none()
                && unit
                    .as_deref()
                    .is_some_and(|u| comparable(u) == comparable(&wanted)),
            other_base_dir,
            problems,
            unit_path: self.file(kind),
            log_path: plan.log_path.clone(),
        }
    }

    /// Installs, or repairs, and starts. Returns whether a service was installed before, and what
    /// runs it now.
    pub fn install(&self, plan: &Plan) -> anyhow::Result<(bool, Kind)> {
        for path in [&plan.exe, &plan.home] {
            if path.to_string_lossy().chars().any(char::is_control) {
                bail!("a service cannot run from {path:?}: the path has a control character");
            }
        }
        // systemd refuses it even in quotes.
        if plan.exe.to_string_lossy().contains(['"', '\'', '\\']) {
            bail!(
                "a service cannot run {}: move the program to a path without quotes and backslashes",
                plan.exe.display()
            );
        }
        let before = self.installed();
        // The unit is per user. Rewriting one that serves another home moves the service onto
        // this home's data, which looks like every thread vanished.
        if let Some(other) = before
            .as_ref()
            .and_then(|(_, unit)| served(unit))
            .filter(|dir| !same_dir(dir, &plan.home))
        {
            bail!(
                "The Ochre service on this machine serves {other}, not {}. Pass --home '{other}' to manage it, or run `ochre service uninstall --home '{other}'` first to move it; both data directories are kept.",
                plan.home.display()
            );
        }
        let kind = self.kind()?;
        let previously = before.is_some();
        if let Some((old, _)) = before {
            self.stop(old, &plan.home)?;
            if old != kind {
                std::fs::remove_file(self.file(old))?;
            }
        }
        let file = self.file(kind);
        for folder in [file.parent(), plan.log_path.parent()]
            .into_iter()
            .flatten()
        {
            std::fs::create_dir_all(folder).with_context(|| folder.display().to_string())?;
        }
        std::fs::write(&file, self.render(kind, plan))
            .with_context(|| file.display().to_string())?;
        if kind == Kind::Systemd {
            self.step("reloading systemd user units", &["daemon-reload"])?;
            self.step("enabling the service", &["enable", UNIT])?;
        }
        self.launch(kind, plan)?;
        Ok((previously, kind))
    }

    /// Whether a service was there to restart.
    pub fn restart(&self, plan: &Plan) -> anyhow::Result<bool> {
        let Some((kind, unit)) = self.installed() else {
            return Ok(false);
        };
        let plan = Plan::new(
            plan.exe.clone(),
            served(&unit).map_or(plan.home.clone(), Into::into),
        );
        self.stop(kind, &plan.home)?;
        self.launch(kind, &plan)?;
        Ok(true)
    }

    /// Whether a service was there to remove.
    pub fn uninstall(&self, plan: &Plan) -> anyhow::Result<bool> {
        let Some((kind, unit)) = self.installed() else {
            return Ok(false);
        };
        let home = served(&unit).map_or(plan.home.clone(), Into::into);
        self.stop(kind, &home)?;
        if kind == Kind::Systemd {
            self.step("disabling the service", &["disable", UNIT])?;
        }
        std::fs::remove_file(self.file(kind))?;
        if kind == Kind::Systemd {
            self.step("reloading systemd user units", &["daemon-reload"])?;
        }
        Ok(true)
    }
}

/// Starts the launcher as the next login would.
fn start_launcher(plan: &Plan) -> anyhow::Result<()> {
    let mut command = std::process::Command::new(&plan.exe);
    command
        .args(arguments(plan))
        .envs(clean_env::stable_exe_vars())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    ochre_os::detach(&mut command);
    command.spawn().context("starting the service")?;
    Ok(())
}

pub fn run(cmd: &ServiceCmd) -> anyhow::Result<()> {
    let plan = Plan::new(clean_env::stable_exe()?, std::path::absolute(cmd.home())?);
    let manager = Manager {
        runner: &SystemRunner,
        config: desktop_entry::config_home()?,
        booted: Path::new("/run/systemd/system").is_dir(),
        stop_timeout: Duration::from_secs(120),
        start: &start_launcher,
    };
    match cmd {
        ServiceCmd::Install { .. } => {
            let (previously, kind) = manager.install(&plan)?;
            super::say_installed(previously, &plan);
            match kind {
                Kind::Systemd if !previously => println!(
                    "It stops when you log out. To keep it running without a login: loginctl enable-linger"
                ),
                Kind::Systemd => {}
                Kind::Autostart => println!(
                    "This system has no systemd, so the desktop starts it at your login ({}).",
                    manager.file(kind).display()
                ),
            }
        }
        ServiceCmd::Status { .. } => println!("{}", super::format_status(&manager.status(&plan))),
        ServiceCmd::Restart { .. } => super::say_restarted(manager.restart(&plan)?),
        ServiceCmd::Uninstall { .. } => super::say_removed(manager.uninstall(&plan)?),
    }
    Ok(())
}
