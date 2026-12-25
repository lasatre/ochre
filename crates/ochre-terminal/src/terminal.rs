//! The [`Terminal`]: a PTY (`portable-pty`, ConPTY on Windows) wired into an
//! `alacritty_terminal::Term`, with a reader thread that feeds PTY output into
//! the parser and wakes a user-supplied callback once per batch.

use std::collections::HashMap;
use std::io::{Read, Write as IoWrite};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config as TermConfig, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use parking_lot::Mutex;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::error::TerminalError;
use crate::screen::{self, CellPoint, Screen};
use crate::shell::resolve_shell_command;

/// Grid dimensions handed to the alacritty `Term`.
#[derive(Debug, Clone, Copy)]
struct Dims {
    cols: usize,
    rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// Called after each batch of PTY output was fed into the grid, so a GUI can
/// schedule a redraw. Called at most once per batch read.
pub type WakerFn = Box<dyn Fn() + Send + Sync>;

fn no_op_waker() {}

/// Options for [`Terminal::spawn`]. Defaults mirror the TS terminal service:
/// 120x30, 5,000 lines of scrollback, the current directory and environment.
pub struct SpawnOptions {
    /// Working directory for the shell.
    pub cwd: PathBuf,
    /// Shell to run; `None` picks the platform default (pwsh/powershell on
    /// Windows, `$SHELL` else `/bin/sh` elsewhere).
    pub shell: Option<String>,
    /// Arguments for the shell. Empty means sensible per-shell defaults.
    pub args: Vec<String>,
    /// Environment overrides applied on top of the inherited environment.
    pub env: HashMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    /// Maximum scrollback lines kept in the grid.
    pub scrollback: usize,
    /// Called after each batch of output is processed; wake a redraw here.
    pub waker: WakerFn,
    /// Text a previous shell of this terminal left (its saved history), shown above the new
    /// shell's first prompt, as T3 replays a terminal's log when it starts again.
    pub history: String,
    /// Runs this command and exits with its status, instead of an interactive shell.
    pub command: Option<String>,
}

impl Default for SpawnOptions {
    fn default() -> Self {
        Self {
            cwd: std::env::current_dir().unwrap_or_default(),
            shell: None,
            args: Vec::new(),
            env: HashMap::new(),
            cols: 120,
            rows: 30,
            scrollback: 5_000,
            waker: Box::new(no_op_waker),
            history: String::new(),
            command: None,
        }
    }
}

/// Events the parser asks the host to perform; queued by the proxy and
/// drained by the reader thread after each batch.
#[derive(Debug)]
enum ProxyEvent {
    Title(String),
    ResetTitle,
    /// Bytes the terminal emulation wants written back to the PTY (e.g. the
    /// cursor position report PowerShell's PSReadLine blocks on).
    PtyWrite(String),
}

#[derive(Clone)]
struct EventProxy {
    /// Shared queue the reader thread drains after each batch.
    slot: Arc<Mutex<Vec<ProxyEvent>>>,
}

impl EventProxy {
    fn new() -> Self {
        Self {
            slot: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        let mut slot = self.slot.lock();
        match event {
            Event::Title(title) => slot.push(ProxyEvent::Title(title)),
            Event::ResetTitle => slot.push(ProxyEvent::ResetTitle),
            Event::PtyWrite(text) => slot.push(ProxyEvent::PtyWrite(text)),
            _ => {}
        }
    }
}

struct TermState {
    term: Term<EventProxy>,
    parser: Processor,
    title: String,
    default_title: String,
    proxy_slot: Arc<Mutex<Vec<ProxyEvent>>>,
}

impl TermState {
    /// Feed one batch of PTY output into the parser.
    fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    /// Apply queued proxy events: title changes and PTY replies.
    fn drain_events(&mut self, writer: &mut dyn IoWrite) {
        let events: Vec<ProxyEvent> = self.proxy_slot.lock().drain(..).collect();
        for event in events {
            match event {
                ProxyEvent::Title(title) => self.title = title,
                ProxyEvent::ResetTitle => self.title = self.default_title.clone(),
                ProxyEvent::PtyWrite(text) => {
                    // The PTY writer only fails when the child is gone.
                    let _ = writer.write_all(text.as_bytes());
                }
            }
        }
        let _ = writer.flush();
    }
}

struct Inner {
    state: Mutex<TermState>,
    writer: Mutex<Box<dyn IoWrite + Send>>,
    pty: Mutex<Box<dyn MasterPty + Send>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// The shell as it started: its pid may belong to another process later.
    #[cfg(target_os = "linux")]
    shell: Option<crate::procs::Proc>,
    exit_status: Mutex<Option<i32>>,
    pid: Option<u32>,
    waker: Box<dyn Fn() + Send + Sync>,
}

/// A running terminal: PTY + parser + grid, UI-agnostic. Its shell ends with it.
pub struct Terminal {
    inner: Arc<Inner>,
}

impl Drop for Terminal {
    /// The reader and the waiter thread hold the state until the shell ends, so a shell nobody
    /// ended would keep running in its folder with no one to see it.
    fn drop(&mut self) {
        self.kill();
    }
}

/// Environment variables that would leak multiplexer or host app context into
/// the shell, matching the TS `TERMINAL_ENV_BLOCKLIST`.
const ENV_BLOCKLIST: [&str; 10] = [
    "PORT",
    "ELECTRON_RENDERER_PORT",
    "ELECTRON_RUN_AS_NODE",
    "TMUX",
    "TMUX_PANE",
    "STY",
    "WINDOW",
    "ZELLIJ",
    "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID",
];

/// What a shell learns about its terminal, as T3 tells it. Ochre may itself have been started
/// from another terminal, whose names mean nothing here, or from the desktop, with none at all.
#[cfg(unix)]
fn own_identity(command: &mut CommandBuilder, given: &HashMap<String, String>) {
    command.env("TERM", "xterm-256color");
    command.env("TERM_PROGRAM", "ochre");
    command.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    if command.get_env("COLORTERM").is_none_or(|v| v.is_empty()) {
        command.env("COLORTERM", "truecolor");
    }
    // fish 4.1 and later can wait 10 s at its start for a terminal that does not answer yet.
    let features = given
        .get("fish_features")
        .cloned()
        .or_else(|| std::env::var("fish_features").ok())
        .unwrap_or_default();
    if !features.contains("query-term") {
        let comma = if features.is_empty() { "" } else { "," };
        command.env("fish_features", format!("{features}{comma}no-query-term"));
    }
}

/// How long a shell and its program may take to leave after a hangup (T3's
/// `DEFAULT_PROCESS_KILL_GRACE_MS`).
#[cfg(target_os = "linux")]
const HANGUP_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// Closes a shell as a terminal window does: a hangup, which an interactive shell passes on to
/// its jobs except those that asked to stay (`nohup`, `disown`), and a kill for the shell and the
/// program in front if they ignore it.
#[cfg(target_os = "linux")]
fn hang_up(shell: &crate::procs::Proc) {
    use crate::procs::{self, Signal};
    let Some(now) = procs::read(shell.pid).filter(|now| now.start == shell.start && !now.zombie)
    else {
        return;
    };
    let front: Vec<procs::Proc> = procs::all()
        .into_iter()
        .filter(|p| {
            p.sid == shell.pid
                && (p.pid == shell.pid || p.pgid == shell.pid || p.pgid == now.foreground)
        })
        .collect();
    for p in &front {
        procs::signal(p, Signal::HUP);
        // A stopped program hears the hangup once it goes on.
        procs::signal(p, Signal::CONT);
    }
    // Shells ignore this one while they are interactive; `sh -c` does not.
    procs::signal(shell, Signal::TERM);
    let _ = thread::Builder::new()
        .name("ochre-terminal-hangup".into())
        .spawn(move || {
            let started = std::time::Instant::now();
            while started.elapsed() < HANGUP_GRACE {
                if !front.iter().any(procs::runs) {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(20));
            }
            for p in &front {
                procs::signal(p, Signal::KILL);
            }
        });
}

impl Terminal {
    /// Spawn a shell in a PTY and start feeding its output into the grid.
    pub fn spawn(options: SpawnOptions) -> Result<Terminal, TerminalError> {
        let cols = options.cols.max(2);
        let rows = options.rows.max(1);

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| TerminalError::open_pty(&*error))?;

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| TerminalError::open_pty(&*error))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|error| TerminalError::open_pty(&*error))?;

        let mut shell_command = resolve_shell_command(options.shell.as_deref(), &options.args);
        if let Some(run) = &options.command {
            shell_command.args = crate::shell::run_args(&shell_command.program, run);
        }
        let mut command = CommandBuilder::new(shell_command.program.as_os_str());
        command.args(&shell_command.args);
        command.cwd(&options.cwd);

        // Strip host/multiplexer context, then apply the caller's overrides.
        for (key, _) in std::env::vars_os() {
            let key = key.to_string_lossy().to_lowercase();
            for blocked in ENV_BLOCKLIST {
                if blocked.eq_ignore_ascii_case(&key) {
                    command.env_remove(blocked);
                }
            }
        }
        #[cfg(unix)]
        own_identity(&mut command, &options.env);
        for (key, value) in &options.env {
            command.env(key, value);
        }
        // ConPTY ignores the terminfo name for TERM; set it explicitly so
        // programs pick 256-color output (mirrors the TS adapter).
        if cfg!(windows) && !options.env.contains_key("TERM") && std::env::var_os("TERM").is_none()
        {
            command.env("TERM", "xterm-256color");
        }

        let child = pair.slave.spawn_command(command).map_err(|error| {
            TerminalError::spawn(&shell_command.program.to_string_lossy(), &*error)
        })?;
        let pid = child.process_id();
        let killer = child.clone_killer();

        let proxy = EventProxy::new();
        let proxy_slot = proxy.slot.clone();
        let default_title = shell_command
            .program
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| shell_command.program.to_string_lossy().to_string());

        let config = TermConfig {
            scrolling_history: options.scrollback,
            ..TermConfig::default()
        };
        let term = Term::new(
            config,
            &Dims {
                cols: cols as usize,
                rows: rows as usize,
            },
            proxy,
        );

        let waker = options.waker;
        let mut parser = Processor::new();
        let mut term = term;
        if !options.history.trim().is_empty() {
            let replay = format!("{}\r\n", options.history.trim_end().replace('\n', "\r\n"));
            parser.advance(&mut term, replay.as_bytes());
        }
        let terminal = Terminal {
            inner: Arc::new(Inner {
                state: Mutex::new(TermState {
                    term,
                    parser,
                    title: default_title.clone(),
                    default_title,
                    proxy_slot,
                }),
                writer: Mutex::new(writer),
                pty: Mutex::new(pair.master),
                killer,
                #[cfg(target_os = "linux")]
                shell: pid.and_then(crate::procs::read),
                exit_status: Mutex::new(None),
                pid,
                waker,
            }),
        };

        terminal.spawn_reader_thread(reader);
        terminal.spawn_waiter_thread(child);
        Ok(terminal)
    }

    fn spawn_reader_thread(&self, mut reader: Box<dyn Read + Send>) {
        let inner = Arc::clone(&self.inner);
        // If the thread cannot start, the grid simply never updates; the
        // waiter thread still tracks the child. There is nothing to recover.
        let _ = thread::Builder::new()
            .name("ochre-terminal-reader".into())
            .spawn(move || {
                let mut buffer = [0u8; 64 * 1024];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(read) => {
                            // One wake per batch: feed the whole read, answer
                            // the parser's queries, then notify.
                            {
                                let mut state = inner.state.lock();
                                state.feed(&buffer[..read]);
                                let mut writer = inner.writer.lock();
                                state.drain_events(&mut *writer);
                            }
                            (inner.waker)();
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                // EOF: the child is going away; give waiters one last chance.
                (inner.waker)();
            });
    }

    fn spawn_waiter_thread(&self, mut child: Box<dyn portable_pty::Child + Send + Sync>) {
        let inner = Arc::clone(&self.inner);
        let _ = thread::Builder::new()
            .name("ochre-terminal-waiter".into())
            .spawn(move || {
                let status = child.wait().ok();
                if let Some(status) = status {
                    *inner.exit_status.lock() = Some(status.exit_code() as i32);
                }
                (inner.waker)();
            });
    }

    /// Write raw bytes (key encodings, paste) to the shell.
    pub fn write(&self, bytes: &[u8]) -> Result<(), TerminalError> {
        let mut writer = self.inner.writer.lock();
        writer
            .write_all(bytes)
            .map_err(|error| TerminalError::write(&error))?;
        writer.flush().map_err(|error| TerminalError::write(&error))
    }

    /// Resize the grid and the PTY.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), TerminalError> {
        let cols = cols.max(2);
        let rows = rows.max(1);
        {
            let mut state = self.inner.state.lock();
            state.term.resize(Dims {
                cols: cols as usize,
                rows: rows as usize,
            });
        }
        self.inner
            .pty
            .lock()
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| TerminalError::resize(&*error))
    }

    /// Terminate the shell (the whole process tree on Windows, what a closed terminal window ends
    /// on Linux).
    pub fn kill(&self) {
        #[cfg(target_os = "linux")]
        if let Some(shell) = &self.inner.shell {
            hang_up(shell);
            return;
        }
        // Clone a killer so a concurrently blocked wait is unaffected.
        let mut killer = self.inner.killer.clone_killer();
        // Errors are expected once the child is already gone.
        let _ = killer.kill();
    }

    /// The child's exit code once it exited, `None` while running.
    pub fn exit_status(&self) -> Option<i32> {
        *self.inner.exit_status.lock()
    }

    /// The current terminal title (shell name until an OSC 0/2 changes it).
    pub fn title(&self) -> String {
        self.inner.state.lock().title.clone()
    }

    /// The shell's process id, when the platform reports one.
    pub fn pid(&self) -> Option<u32> {
        self.inner.pid
    }

    /// A plain-data copy of the visible grid, cursor, and scroll offset.
    pub fn snapshot(&self) -> Screen {
        let state = self.inner.state.lock();
        screen::snapshot(&state.term)
    }

    /// Scroll the viewport: positive into scrollback, negative back down.
    pub fn scroll(&self, delta_lines: i32) {
        let mut state = self.inner.state.lock();
        state.term.scroll_display(Scroll::Delta(delta_lines));
    }

    /// Back to the newest output (T3's "Jump to latest").
    pub fn scroll_to_bottom(&self) {
        let mut state = self.inner.state.lock();
        state.term.scroll_display(Scroll::Bottom);
    }

    /// How many lines scrollback holds above the screen.
    pub fn history_lines(&self) -> usize {
        self.inner.state.lock().term.grid().history_size()
    }

    /// Whether the terminal is in application cursor keys mode (DECCKM), to
    /// feed back into [`encode_key`](crate::encode_key).
    pub fn app_cursor(&self) -> bool {
        let state = self.inner.state.lock();
        state.term.mode().contains(TermMode::APP_CURSOR)
    }

    /// Everything the terminal shows and keeps in scrollback, as plain text: wrapped rows are
    /// joined, trailing blanks trimmed, and only the last `max_lines` lines and `max_bytes`
    /// bytes kept (T3 keeps 5,000 lines and 8 MiB of a terminal's history).
    pub fn history_text(&self, max_lines: usize, max_bytes: usize) -> String {
        let state = self.inner.state.lock();
        let grid = state.term.grid();
        let top = -(grid.history_size() as i32);
        let rows = grid.screen_lines() as i32;
        let cols = grid.columns();
        let mut lines: Vec<String> = Vec::new();
        let mut current = String::new();
        for row in top..rows {
            let line = &grid[Line(row)];
            for col in 0..cols {
                let cell = &line[Column(col)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                current.push(cell.c);
            }
            let wrapped = line[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
            if !wrapped {
                lines.push(current.trim_end().to_owned());
                current.clear();
            }
        }
        if !current.is_empty() {
            lines.push(current.trim_end().to_owned());
        }
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        let start = lines.len().saturating_sub(max_lines);
        let mut text = lines[start..].join("\n");
        if text.len() > max_bytes {
            let mut cut = text.len() - max_bytes;
            while !text.is_char_boundary(cut) {
                cut += 1;
            }
            // Start at a whole line.
            let cut = text[cut..].find('\n').map_or(cut, |n| cut + n + 1);
            text = text[cut..].to_owned();
        }
        text
    }

    /// Extract the text between two viewport-relative points (rows may be
    /// negative to reach into scrollback). Rows are trimmed of trailing blanks.
    pub fn selection_text(&self, start: CellPoint, end: CellPoint) -> String {
        let state = self.inner.state.lock();
        let grid = state.term.grid();
        let display_offset = grid.display_offset() as i32;
        let rows = grid.screen_lines() as i32;
        let cols = grid.columns();

        let (start, end) = if (start.row, start.col) <= (end.row, end.col) {
            (start, end)
        } else {
            (end, start)
        };
        // Clamp into the buffer that is actually retained.
        let first_row = start.row.max(-display_offset);
        let last_row = end.row.min(rows - 1);

        let mut lines: Vec<String> = Vec::new();
        for row in first_row..=last_row {
            let line = Line(row - display_offset);
            let col_start = if row == start.row { start.col } else { 0 };
            let col_end = if row == end.row {
                end.col.min(cols - 1)
            } else {
                cols - 1
            };
            let mut text = String::new();
            for col in col_start..=col_end {
                let cell = &grid[line][Column(col)];
                // Wide characters occupy two cells; skip their spacer.
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                text.push(cell.c);
            }
            lines.push(text.trim_end().to_owned());
        }
        lines.join("\n")
    }
}
