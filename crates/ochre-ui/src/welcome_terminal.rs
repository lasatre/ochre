//! Welcome's install and sign-in terminal, after T3's `AgentInstallTerminal`: a shell opens under
//! the Agents band with the command typed at its prompt, not run, so the user reads it and
//! presses Enter. It belongs to no thread (T3 uses the synthetic thread `onboarding-agent-setup`).

use ochre_i18n::{jsx, t};
use std::path::Path;

use ochre_core::ProviderKind;
use ochre_wire::auth::Target;
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::terminals::input_key;

/// How long a setup shell stays quiet before the agent is checked again. T3 checks when the
/// command's process ends; Ochre cannot see that, so a pause in the output stands for it.
const QUIET_SECS: f64 = 2.0;
const VIEWPORT_HEIGHT: f32 = 256.0;
const COLS: u16 = 100;
const ROWS: u16 = 14;

/// T3's `ExecutionEnvironmentPlatformOs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Os {
    Windows,
    Mac,
    Linux,
}

impl Os {
    pub(crate) fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

/// T3's `quoteProviderBinary`: a path of safe characters is typed as is, anything else is quoted
/// for the platform's shell (PowerShell on Windows).
pub(crate) fn quote_binary(binary: &str, os: Os) -> String {
    let safe = !binary.is_empty()
        && binary
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./:\\-".contains(c));
    if safe && (os == Os::Windows || !binary.contains('\\')) {
        return binary.to_owned();
    }
    if os == Os::Windows {
        return format!("& '{}'", binary.replace('\'', "''"));
    }
    if let Some(rest) = binary
        .strip_prefix("~/")
        .or_else(|| binary.strip_prefix("~\\"))
    {
        return format!("~/'{}'", rest.replace('\'', "'\"'\"'"));
    }
    format!("'{}'", binary.replace('\'', "'\"'\"'"))
}

/// T3's `NATIVE_INSTALL_COMMANDS`: these need no Node or npm.
fn install_command(kind: ProviderKind, os: Os) -> Option<&'static str> {
    match (kind, os) {
        (ProviderKind::ClaudeCode, Os::Windows) => Some("irm https://claude.ai/install.ps1 | iex"),
        (ProviderKind::ClaudeCode, _) => Some("curl -fsSL https://claude.ai/install.sh | bash"),
        (ProviderKind::Codex, Os::Windows) => {
            Some("irm https://chatgpt.com/codex/install.ps1 | iex")
        }
        (ProviderKind::Codex, _) => Some("curl -fsSL https://chatgpt.com/codex/install.sh | sh"),
        // Pi has no native installer: it is an npm package that needs Node.js 22.19 or newer.
        (ProviderKind::Pi, _) => Some(ochre_engine::provider::pi_wire::INSTALL_COMMAND),
        _ => None,
    }
}

/// T3's `resolveOnboardingProviderLoginCommand`, with the binary from settings.
fn login_command(kind: ProviderKind, binary: Option<&Path>, os: Os) -> Option<String> {
    let binary = |fallback: &str| {
        let path = binary.map(|b| b.to_string_lossy().into_owned());
        quote_binary(
            path.as_deref()
                .filter(|p| !p.is_empty())
                .unwrap_or(fallback),
            os,
        )
    };
    match kind {
        ProviderKind::ClaudeCode => Some(t!("{binary} auth login", binary = binary("claude"))),
        ProviderKind::Codex => Some(t!("{binary} login", binary = binary("codex"))),
        // Pi signs in from inside: `pi`, then /login.
        ProviderKind::Pi => Some(binary("pi")),
        ProviderKind::Muse => Some(t!("{binary} login", binary = binary("muse"))),
        _ => None,
    }
}

/// The command Welcome types for an agent: its install command when it is not installed, its
/// login command when it is. `None` for agents Welcome cannot set up in a terminal.
pub(crate) fn setup_command(
    kind: ProviderKind,
    installed: bool,
    binary: Option<&Path>,
    os: Os,
) -> Option<String> {
    if installed {
        login_command(kind, binary, os)
    } else {
        install_command(kind, os).map(str::to_owned)
    }
}

/// T3's `setupState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Setup {
    Preparing,
    Ready,
    WriteFailed,
    OpenFailed,
}

/// The header's line (T3 shows the command in a code chip when the typing failed).
pub(crate) fn status_line(state: Setup) -> String {
    match state {
        Setup::Ready => t!("Review the command, then press Enter to run it."),
        Setup::OpenFailed => t!("Could not open the setup terminal."),
        Setup::Preparing => t!("Preparing command..."),
        Setup::WriteFailed => String::new(),
    }
}

/// The one setup terminal Welcome has open.
pub(crate) struct SetupTerminal {
    pub(crate) target: Target,
    /// The shell's id, also the pane's.
    pub(crate) id: String,
    pub(crate) command: String,
    pub(crate) state: Setup,
    /// When the shell last printed something nobody has checked on yet.
    output_at: Option<f64>,
}

/// Whether a pane id is a setup shell's (see [`SetupTerminal::id`]).
pub(crate) fn is_setup_pane(id: &str) -> bool {
    id.starts_with("onboarding-")
}

fn header(kit: &Kit, t: &SetupTerminal) -> El {
    let status = if t.state == Setup::WriteFailed {
        row().child(
            crate::welcome::rich_with(
                t!(
                    "Run {command} in this terminal.",
                    command = t.command.clone()
                ),
                &t.command,
                |span| span.mono().color(kit.c.text_base).bg(kit.c.layer_01, 4.0),
            )
            .font(kit.ty.small_medium)
            .color(kit.c.text_muted),
        )
    } else {
        row().child(
            text(status_line(t.state))
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
    };
    let mut buttons = row().gap(4.0).center_y();
    if t.state == Setup::OpenFailed {
        buttons = buttons.child(
            Button::new(jsx!("Retry"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.welcome_retry_terminal(tx))
                .build(kit)
                .key("welcome-terminal-retry"),
        );
    }
    buttons = buttons.child(
        Button::new(jsx!("Close"))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::GhostMuted)
            .on_press(|state: &mut AppState| state.welcome_close_terminal())
            .build(kit)
            .key("welcome-terminal-close"),
    );
    row()
        .w_full()
        .px(12.0)
        .py(6.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted.alpha(0.6))
        .border_layout()
        .child(status.grow(1.0).shrink().min_w(0.0))
        .child(buttons)
}

/// The panel under the Agents band: rounded, bordered, a header strip and a 256 px viewport.
pub(crate) fn panel(state: &AppState, kit: &Kit, t: &SetupTerminal) -> El {
    let shown = matches!(t.state, Setup::Ready | Setup::WriteFailed);
    let viewport = el().w_full().h(VIEWPORT_HEIGHT);
    let viewport = if shown {
        viewport.child(crate::terminal_view::terminal_screen(state, &t.id, kit))
    } else {
        viewport
    };
    col()
        .key("welcome-terminal")
        .role("group")
        .label(t!("Install {agent}", agent = agent_name(&t.target)))
        .w_full()
        .mt(16.0)
        .radius(kit.radius.lg)
        .clip_rounded(kit.radius.lg)
        .border(1.0, kit.c.border_muted.alpha(0.7))
        .fill(kit.c.bg_base)
        .child(header(kit, t))
        .child(viewport)
}

fn agent_name(target: &Target) -> String {
    match target {
        Target::Builtin(kind) => kind.label().to_owned(),
        Target::Agent(id) => id.clone(),
    }
}

impl AppState {
    /// Whether Welcome's terminal is open for this agent (its button is then disabled).
    pub(crate) fn welcome_terminal_open_for(&self, target: &Target) -> bool {
        self.welcome
            .as_ref()
            .and_then(|page| page.terminal.as_deref())
            .is_some_and(|t| &t.target == target)
    }

    /// The command Install / Sign in types for this agent, from its status and settings.
    fn welcome_setup_command(&self, kind: ProviderKind) -> Option<String> {
        let installed = self.provider_status.get(&kind).is_some_and(|s| s.installed);
        setup_command(
            kind,
            installed,
            self.settings.provider(kind).binary.as_deref(),
            Os::current(),
        )
    }

    /// Opens (replacing any earlier) setup terminal for an agent.
    pub(crate) fn welcome_open_terminal(&mut self, target: &Target, tx: &mut Tx) {
        let Target::Builtin(kind) = target else {
            return;
        };
        let Some(command) = self.welcome_setup_command(*kind) else {
            return;
        };
        self.welcome_end_terminal();
        let id = format!("onboarding-{}-{}", target.key(), crate::view::now_millis());
        if let Some(page) = self.welcome.as_mut() {
            page.terminal = Some(Box::new(SetupTerminal {
                target: target.clone(),
                id: id.clone(),
                command,
                state: Setup::Preparing,
                output_at: None,
            }));
        }
        tx.focus_when_shown(input_key(&id), false);
        self.welcome_spawn_terminal();
    }

    pub(crate) fn welcome_retry_terminal(&mut self, tx: &mut Tx) {
        let Some(t) = self
            .welcome
            .as_mut()
            .and_then(|page| page.terminal.as_deref_mut())
        else {
            return;
        };
        t.state = Setup::Preparing;
        let id = t.id.clone();
        self.welcome_spawn_terminal();
        tx.focus_when_shown(input_key(&id), false);
    }

    /// Opens the shell off the UI thread (starting one takes a few hundred ms), then types the
    /// command at its prompt.
    fn welcome_spawn_terminal(&mut self) {
        let Some(t) = self
            .welcome
            .as_ref()
            .and_then(|page| page.terminal.as_deref())
        else {
            return;
        };
        let (id, command) = (t.id.clone(), t.command.clone());
        let client = self.client.clone();
        self.spawn_message(async move {
            let thread_id = ochre_core::ThreadId::from(ochre_wire::SETUP_THREAD_ID);
            let opened = match client.terminal_open(&thread_id, &id, COLS, ROWS).await {
                Err(_) => Setup::OpenFailed,
                Ok(()) => match client
                    .call::<ochre_wire::method::TerminalWrite>(ochre_wire::TerminalWriteParams {
                        thread_id,
                        terminal_id: id.clone(),
                        data: command,
                    })
                    .await
                {
                    Ok(_) => Setup::Ready,
                    Err(_) => Setup::WriteFailed,
                },
            };
            Incoming::SetupTerminal { id, state: opened }
        });
    }

    /// The shell opened (or did not).
    pub(crate) fn welcome_terminal_opened(&mut self, id: &str, state: Setup) {
        let current = self
            .welcome
            .as_mut()
            .and_then(|page| page.terminal.as_deref_mut())
            .filter(|t| t.id == id);
        match current {
            Some(t) => {
                t.state = state;
                self.refresh_setup_screen(id);
            }
            // Closed while it opened: end the shell that just came up.
            None => self.close_setup_terminal(id),
        }
    }

    fn refresh_setup_screen(&mut self, id: &str) {
        self.refresh_terminal(id);
    }

    /// Ends a setup shell on the host and forgets its history.
    fn close_setup_terminal(&self, id: &str) {
        let (client, id) = (self.client.clone(), id.to_owned());
        self.rt.spawn(async move {
            let thread_id = ochre_core::ThreadId::from(ochre_wire::SETUP_THREAD_ID);
            let _ = client.terminal_close(&thread_id, &id).await;
        });
    }

    /// New output, or the shell exited (T3 closes the panel when its shell exits).
    pub(crate) fn welcome_terminal_updated(&mut self, id: &str) {
        let clock = self.clock;
        let Some(t) = self
            .welcome
            .as_mut()
            .and_then(|page| page.terminal.as_deref_mut())
            .filter(|t| t.id == id)
        else {
            return;
        };
        t.output_at = Some(clock);
        let exited = self.pane_state(id).is_some_and(|t| t.exit_status.is_some());
        if exited {
            self.welcome_close_terminal();
        } else {
            self.refresh_setup_screen(id);
        }
    }

    /// Checks the agent again once its shell has gone quiet; returns whether anything changed.
    pub(crate) fn welcome_terminal_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let Some(t) = self
            .welcome
            .as_mut()
            .and_then(|page| page.terminal.as_deref_mut())
        else {
            return false;
        };
        let Some(at) = t.output_at else {
            return false;
        };
        if clock < at + QUIET_SECS {
            tx.wake_at(at + QUIET_SECS);
            return false;
        }
        t.output_at = None;
        if let Target::Builtin(kind) = t.target.clone() {
            self.check_provider(kind, true);
        }
        false
    }

    /// Ends the shell and forgets its history and pane.
    pub(crate) fn welcome_end_terminal(&mut self) -> bool {
        let Some(t) = self.welcome.as_mut().and_then(|page| page.terminal.take()) else {
            return false;
        };
        self.close_setup_terminal(&t.id);
        self.terminal_panes.drop_screen(&t.id);
        self.terminal_panes.selections.remove(&t.id);
        self.terminal_panes.cells.remove(&t.id);
        true
    }

    /// Close: ends the shell and checks every agent again, as T3 does.
    pub(crate) fn welcome_close_terminal(&mut self) {
        if self.welcome_end_terminal() {
            self.check_providers(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_commands_follow_t3() {
        let install = |os| setup_command(ProviderKind::ClaudeCode, false, None, os);
        assert_eq!(
            install(Os::Windows).as_deref(),
            Some("irm https://claude.ai/install.ps1 | iex")
        );
        assert_eq!(
            install(Os::Mac).as_deref(),
            Some("curl -fsSL https://claude.ai/install.sh | bash")
        );
        assert_eq!(install(Os::Linux), install(Os::Mac));
        assert_eq!(
            setup_command(ProviderKind::Kiro, false, None, Os::Linux),
            None
        );
    }

    #[test]
    fn login_commands_quote_the_binary_for_the_shell() {
        let login = |binary: Option<&str>, os| {
            setup_command(ProviderKind::ClaudeCode, true, binary.map(Path::new), os)
        };
        assert_eq!(login(None, Os::Linux).as_deref(), Some("claude auth login"));
        assert_eq!(
            login(Some(""), Os::Windows).as_deref(),
            Some("claude auth login")
        );
        assert_eq!(
            login(Some("C:\\Tools\\claude.exe"), Os::Windows).as_deref(),
            Some("C:\\Tools\\claude.exe auth login")
        );
        assert_eq!(
            login(Some("C:\\Program Files\\Claude\\claude.exe"), Os::Windows).as_deref(),
            Some("& 'C:\\Program Files\\Claude\\claude.exe' auth login")
        );
        assert_eq!(
            login(Some("/opt/my tools/claude"), Os::Linux).as_deref(),
            Some("'/opt/my tools/claude' auth login")
        );
        assert_eq!(
            login(Some("/home/o'neil/claude"), Os::Mac).as_deref(),
            Some("'/home/o'\"'\"'neil/claude' auth login")
        );
    }

    #[test]
    fn quoting_handles_backslashes_and_home_paths() {
        assert_eq!(
            quote_binary("/usr/bin/claude", Os::Linux),
            "/usr/bin/claude"
        );
        assert_eq!(quote_binary("a\\b", Os::Linux), "'a\\b'");
        assert_eq!(quote_binary("a\\b", Os::Windows), "a\\b");
        assert_eq!(
            quote_binary("~/bin/my claude", Os::Linux),
            "~/'bin/my claude'"
        );
        assert_eq!(quote_binary("it's", Os::Windows), "& 'it''s'");
    }

    #[test]
    fn status_lines_follow_t3() {
        assert_eq!(
            status_line(Setup::Ready),
            "Review the command, then press Enter to run it."
        );
        assert_eq!(
            status_line(Setup::OpenFailed),
            "Could not open the setup terminal."
        );
        assert_eq!(status_line(Setup::Preparing), "Preparing command...");
    }
}
