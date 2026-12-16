//! A scripted shell for headless terminal runs (`OCHRE_TERMINAL_SHELL`): a fixed banner and
//! prompt, so a terminal's screen is the same on every machine and every run.
//!
//! It reads a line at a time (the console echoes what is typed) and answers `ran: <line>`.
//! `exit` ends it; `big` prints 60 numbered lines (scrollback); `wide` prints wide
//! and accented characters. `-c <command>` (how a project action runs) prints `ran: <command>`
//! and exits.

use std::io::{BufRead, Write};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = std::io::stdout();
    if let Some(at) = args.iter().position(|a| a == "-c") {
        let _ = writeln!(
            out,
            "ran: {}",
            args.get(at + 1).cloned().unwrap_or_default()
        );
        return;
    }
    let _ = writeln!(out, "ochre fake shell");
    let _ = write!(out, "$ ");
    let _ = out.flush();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        match line {
            "exit" => return,
            "big" => {
                for n in 1..=60 {
                    let _ = writeln!(out, "line {n:02}");
                }
            }
            "wide" => {
                let _ = writeln!(out, "wide: 世界 ñ end");
            }
            "" => {}
            other => {
                let _ = writeln!(out, "ran: {other}");
            }
        }
        let _ = write!(out, "$ ");
        let _ = out.flush();
    }
}
