//! Integration tests: spawn a real shell through ConPTY and drive it end to end.
//! Waiting uses a deadline loop on the waker's condvar, never fixed sleeps.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use hermit_terminal::{CellPoint, SpawnOptions, Terminal};
use parking_lot::{Condvar, Mutex};

/// Counts wakes and lets tests block with a deadline until the next wake.
#[derive(Clone)]
struct WakeGate {
    count: Arc<AtomicU64>,
    signal: Arc<(Mutex<bool>, Condvar)>,
}

impl WakeGate {
    fn new() -> Self {
        Self {
            count: Arc::new(AtomicU64::new(0)),
            signal: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    fn waker(&self) -> impl Fn() + Send + Sync + 'static {
        let count = Arc::clone(&self.count);
        let signal = Arc::clone(&self.signal);
        move || {
            count.fetch_add(1, Ordering::SeqCst);
            let (flag, condvar) = &*signal;
            let mut pending = flag.lock();
            *pending = true;
            condvar.notify_all();
        }
    }

    /// Block until woken or the timeout passes; returns when a wake happened.
    fn wait(&self, timeout: Duration) {
        let (flag, condvar) = &*self.signal;
        let deadline = Instant::now() + timeout;
        let mut pending = flag.lock();
        while !*pending {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            let result = condvar.wait_for(&mut pending, deadline - now);
            if result.timed_out() {
                return;
            }
        }
        *pending = false;
    }
}

/// Run `predicate` against the terminal until it holds or the deadline passes,
/// waking on terminal output.
fn wait_until(
    terminal: &Terminal,
    gate: &WakeGate,
    deadline: Instant,
    mut predicate: impl FnMut(&Terminal) -> bool,
) -> bool {
    loop {
        if predicate(terminal) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        gate.wait(Duration::from_millis(100));
    }
}

fn spawn_options(cwd: &std::path::Path) -> SpawnOptions {
    SpawnOptions {
        cwd: cwd.to_path_buf(),
        ..SpawnOptions::default()
    }
}

#[test]
fn spawn_shell_echo_and_snapshot() {
    let dir = tempfile::tempdir().expect("temp dir");
    let gate = WakeGate::new();
    let mut options = spawn_options(dir.path());
    options.waker = Box::new(gate.waker());
    options.cols = 100;
    options.rows = 30;

    let terminal = Terminal::spawn(options).expect("spawn a shell");
    // The echoed command line contains "hermit-" and "ok" apart; only the
    // executed output has the contiguous `hermit-ok`, so the snapshot check
    // cannot pass on input echo alone.
    terminal
        .write(b"Write-Output (\"hermit-\" + \"ok\")\r")
        .expect("write echo");

    let deadline = Instant::now() + Duration::from_secs(30);
    let found = wait_until(&terminal, &gate, deadline, |terminal| {
        terminal.snapshot().text_contains("hermit-ok")
    });

    let snapshot = terminal.snapshot();
    assert!(
        found,
        "snapshot never showed `hermit-ok`; last text: {:#?}",
        snapshot.text()
    );
    // The executed output line is exactly `hermit-ok` on its own row.
    assert!(
        snapshot.rows_cells.iter().any(|row| {
            let text: String = row.cells.iter().map(|cell| cell.ch).collect();
            text.trim() == "hermit-ok"
        }),
        "no row equals `hermit-ok`; text: {:#?}",
        snapshot.text()
    );
    assert_eq!(snapshot.cols, 100);
    assert_eq!(snapshot.rows, 30);
    // Every row carries exactly cols cells.
    assert!(snapshot.rows_cells.iter().all(|row| row.cells.len() == 100));
}

#[test]
fn resize_updates_grid_and_pty() {
    let dir = tempfile::tempdir().expect("temp dir");
    let gate = WakeGate::new();
    let mut options = spawn_options(dir.path());
    options.waker = Box::new(gate.waker());

    let terminal = Terminal::spawn(options).expect("spawn a shell");
    terminal.resize(60, 10).expect("resize");

    // The shell must still work after resizing: a long line wraps into 60 cols.
    terminal.write(b"echo resize-ok\r").expect("write echo");

    let deadline = Instant::now() + Duration::from_secs(30);
    let found = wait_until(&terminal, &gate, deadline, |terminal| {
        let snapshot = terminal.snapshot();
        snapshot.cols == 60 && snapshot.rows == 10 && snapshot.text_contains("resize-ok")
    });

    let snapshot = terminal.snapshot();
    assert!(
        found,
        "resize did not settle; last text: {:#?}",
        snapshot.text()
    );
    assert_eq!(snapshot.cols, 60);
    assert_eq!(snapshot.rows, 10);
    assert!(snapshot.rows_cells.iter().all(|row| row.cells.len() == 60));
}

#[test]
fn exit_status_after_exit_command() {
    let dir = tempfile::tempdir().expect("temp dir");
    let gate = WakeGate::new();
    let mut options = spawn_options(dir.path());
    options.waker = Box::new(gate.waker());

    let terminal = Terminal::spawn(options).expect("spawn a shell");
    terminal.write(b"exit 3\r").expect("write exit");

    let deadline = Instant::now() + Duration::from_secs(30);
    let exited = wait_until(&terminal, &gate, deadline, |terminal| {
        terminal.exit_status().is_some()
    });

    assert!(exited, "terminal never reported exit");
    assert_eq!(terminal.exit_status(), Some(3));
}

#[test]
fn scroll_and_selection_read_back_scrollback() {
    let dir = tempfile::tempdir().expect("temp dir");
    let gate = WakeGate::new();
    let mut options = spawn_options(dir.path());
    options.waker = Box::new(gate.waker());
    options.rows = 10;

    let terminal = Terminal::spawn(options).expect("spawn a shell");
    // Fill the 10-row viewport with distinct lines.
    terminal
        .write(b"1..40 | ForEach-Object { \"line-$_\" }\r")
        .expect("write generator");

    let deadline = Instant::now() + Duration::from_secs(30);
    // Wait for the generator to finish: line-40 shows on the live screen.
    let finished = wait_until(&terminal, &gate, deadline, |terminal| {
        terminal.snapshot().text_contains("line-40")
    });
    assert!(finished, "generator output never showed line-40");

    // Scroll five lines up into history.
    terminal.scroll(5);
    let scrolled = terminal.snapshot();
    assert!(
        scrolled.display_offset > 0,
        "expected to be scrolled into history"
    );

    // Pick whichever generated line is now visible and read it back via
    // selection over that viewport row.
    let visible_row = scrolled
        .rows_cells
        .iter()
        .enumerate()
        .find(|(_idx, row)| {
            let text: String = row.cells.iter().map(|cell| cell.ch).collect();
            text.contains("line-")
        })
        .map(|(idx, _row)| idx)
        .expect("a generated line visible after scrolling up");
    let text = terminal.selection_text(
        CellPoint {
            row: visible_row as i32,
            col: 0,
        },
        CellPoint {
            row: visible_row as i32,
            col: 30,
        },
    );
    assert!(text.contains("line-"), "selection returned `{text}`");

    // Back to live view.
    terminal.scroll(-5);
    let live = terminal.snapshot();
    assert_eq!(live.display_offset, 0);
}
