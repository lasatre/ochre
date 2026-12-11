//! `ochre triage`: writes a session and runs one of the user's agent CLIs on it, interactively
//! (T3's `cli/triage.ts`). It never starts an Ochre owner. The process-facing parts (the
//! terminal, spawning) are passed in, so the rules are tested without either.

use std::ffi::OsString;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use super::context::{Entry, build_launch_prompt};
use super::session::{Session, describe_owner, write_session};

/// An agent CLI that can run interactively on a prompt, like T3's Claude Code, Codex and
/// Antigravity.
#[derive(Debug)]
pub struct Agent {
    pub id: &'static str,
    pub command: &'static str,
    pub label: &'static str,
    /// The variable that moves the agent's state, and the folder under the user's home it
    /// defaults to; `state_subdir` is added when the variable is set.
    pub state_env: &'static str,
    pub default_state_dir: &'static str,
    pub state_subdir: &'static str,
    pub prompt_args: &'static [&'static str],
    pub takes_model: bool,
    /// An environment variable that names the executable, for tests and fakes.
    pub binary_env: Option<&'static str>,
}

/// Claude Code, Codex (`codex "<prompt>"`), OpenCode (`opencode --prompt` opens its terminal UI
/// on a prompt) and Antigravity (`agy --prompt-interactive`).
pub const AGENTS: [Agent; 4] = [
    Agent {
        id: "claude",
        command: "claude",
        label: "Claude Code",
        state_env: "CLAUDE_CONFIG_DIR",
        default_state_dir: ".claude",
        state_subdir: "",
        prompt_args: &[],
        takes_model: true,
        binary_env: Some("OCHRE_CLAUDE_BIN"),
    },
    Agent {
        id: "codex",
        command: "codex",
        label: "Codex",
        state_env: "CODEX_HOME",
        default_state_dir: ".codex",
        state_subdir: "",
        prompt_args: &[],
        takes_model: true,
        binary_env: Some("OCHRE_CODEX_BIN"),
    },
    Agent {
        id: "opencode",
        command: "opencode",
        label: "OpenCode",
        state_env: "XDG_DATA_HOME",
        default_state_dir: ".local/share/opencode",
        state_subdir: "opencode",
        prompt_args: &["--prompt"],
        takes_model: false,
        binary_env: Some("OCHRE_OPENCODE_BIN"),
    },
    Agent {
        id: "antigravity",
        command: "agy",
        label: "Antigravity",
        state_env: "GEMINI_HOME",
        default_state_dir: ".gemini",
        state_subdir: "",
        prompt_args: &["--prompt-interactive"],
        takes_model: true,
        binary_env: None,
    },
];

/// The `--agent` values.
pub const AGENT_IDS: [&str; 4] = ["claude", "codex", "opencode", "antigravity"];

/// An agent found on this machine.
#[derive(Clone, Debug)]
pub struct Installed {
    pub agent: &'static Agent,
    pub path: PathBuf,
}

/// The agent CLIs on PATH (or named by their `OCHRE_*_BIN` override).
pub fn installed_agents() -> Vec<Installed> {
    AGENTS
        .iter()
        .filter_map(|agent| {
            let path = agent
                .binary_env
                .and_then(std::env::var_os)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| which::which(agent.command).ok())?;
            Some(Installed { agent, path })
        })
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error("`{0}` is not installed or was not found on PATH.")]
    Unavailable(String),
    #[error(
        "Multiple supported agent CLIs are installed and there is no terminal to ask which to use. Re-run with --agent claude, --agent codex, --agent opencode, or --agent antigravity."
    )]
    ChoiceRequired,
    #[error("Could not start `{0}`.")]
    Spawn(String, #[source] std::io::Error),
    #[error("`{0}` does not take --model here; choose the model inside it.")]
    ModelUnsupported(String),
    #[error("Could not write the triage session files.")]
    Write(#[source] std::io::Error),
}

/// What to run.
#[derive(Clone, Debug)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
}

pub struct CliOptions {
    pub home: PathBuf,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub cli_version: String,
    pub launched_as: String,
}

/// T3's `matchAgentAnswer`: a menu number or an agent id.
fn match_answer<'a>(installed: &'a [Installed], answer: &str) -> Option<&'a Installed> {
    let answer = answer.trim();
    installed
        .iter()
        .enumerate()
        .find(|(i, _)| (i + 1).to_string() == answer)
        .map(|(_, i)| i)
        .or_else(|| {
            installed
                .iter()
                .find(|i| i.agent.id == answer.to_ascii_lowercase())
        })
}

/// Asks which agent until the answer matches; `None` when the input ends first.
fn pick<'a>(
    installed: &'a [Installed],
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> std::io::Result<Option<&'a Installed>> {
    let menu = installed
        .iter()
        .enumerate()
        .map(|(i, a)| format!("  [{}] {}", i + 1, a.agent.label))
        .collect::<Vec<_>>()
        .join("\n");
    loop {
        write!(out, "Run triage with:\n{menu}\n> ")?;
        out.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if let Some(picked) = match_answer(installed, &line) {
            return Ok(Some(picked));
        }
    }
}

fn state_dir(agent: &Agent, get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(dir) = get(agent.state_env)
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty())
    {
        return Path::new(&dir).join(agent.state_subdir);
    }
    let home = get("USERPROFILE")
        .or_else(|| get("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(agent.default_state_dir)
}

fn files_lines(session: &Session) -> Vec<String> {
    vec![
        "The triage prompt and machine context were written to:".to_owned(),
        format!("  {}", session.prompt_file.display()),
        format!("  {}", session.context_file.display()),
    ]
}

/// Runs the whole command and returns the exit code. `tty` is whether both stdin and stdout are
/// terminals; `spawn` runs the agent with the terminal attached and returns its exit code.
pub fn run_cli(
    options: &CliOptions,
    installed: &[Installed],
    tty: bool,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    spawn: &mut dyn FnMut(&Launch) -> std::io::Result<i32>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<i32, CliError> {
    let trace = crate::trace::TraceConfig::from_env(&options.home);
    let session = write_session(
        &options.home,
        &trace,
        Entry::Cli {
            cli_version: options.cli_version.clone(),
            launched_as: options.launched_as.clone(),
        },
        describe_owner(&options.home),
        None,
    )
    .map_err(CliError::Write)?;
    let say = |out: &mut dyn Write, text: &str| {
        let _ = writeln!(out, "{text}");
    };

    let selected: Option<&Installed> =
        match options.agent.as_deref() {
            Some(wanted) => Some(installed.iter().find(|i| i.agent.id == wanted).ok_or_else(
                || {
                    CliError::Unavailable(
                        AGENTS
                            .iter()
                            .find(|a| a.id == wanted)
                            .map_or(wanted, |a| a.command)
                            .to_owned(),
                    )
                },
            )?),
            None if installed.len() == 1 => installed.first(),
            None if installed.len() > 1 => {
                // The picker needs terminal output too, or its invisible prompt hangs.
                if !tty {
                    return Err(CliError::ChoiceRequired);
                }
                match pick(installed, input, out).map_err(CliError::Write)? {
                    Some(picked) => Some(picked),
                    None => {
                        say(out, "\nNo agent started.");
                        return Ok(0);
                    }
                }
            }
            None => None,
        };

    let Some(selected) = selected else {
        let commands = AGENTS.map(|a| a.command).join(", ");
        let mut lines = vec![
            format!("No supported agent CLI ({commands}) was found on this machine."),
            String::new(),
        ];
        lines.extend(files_lines(&session));
        lines.push(String::new());
        lines.push("Paste the prompt file into any coding agent to run triage by hand.".to_owned());
        say(out, &lines.join("\n"));
        return Ok(0);
    };

    let agent = selected.agent;
    if options.model.is_some() && !agent.takes_model {
        return Err(CliError::ModelUnsupported(agent.command.to_owned()));
    }
    let launch_prompt = build_launch_prompt(&session.prompt_file);
    let mut args: Vec<OsString> = Vec::new();
    if let Some(model) = &options.model {
        args.push("--model".into());
        args.push(model.into());
    }
    args.extend(agent.prompt_args.iter().map(OsString::from));
    args.push(launch_prompt.clone().into());
    let launch = Launch {
        program: selected.path.clone(),
        args,
        cwd: session.dir.clone(),
    };
    say(
        out,
        &format!("Starting {}. It will ask what went wrong.\n", agent.label),
    );
    let code = spawn(&launch).map_err(|e| CliError::Spawn(agent.command.to_owned(), e))?;
    if code != 0 {
        let mut lines = vec![
            String::new(),
            format!("{} exited with code {code}.", agent.label),
            String::new(),
            format!(
                "{} keeps its state in {}.",
                agent.label,
                state_dir(agent, env).display()
            ),
            format!(
                "If that drive is out of space, free some up or set {} to a folder on another drive.",
                agent.state_env
            ),
            String::new(),
        ];
        lines.extend(files_lines(&session));
        lines.push(String::new());
        lines.push(format!(
            "To retry, start `{}` yourself with any flags it suggested, or use any coding agent, and give it this prompt:",
            agent.command
        ));
        lines.push(launch_prompt);
        say(out, &lines.join("\n"));
    }
    Ok(code)
}
