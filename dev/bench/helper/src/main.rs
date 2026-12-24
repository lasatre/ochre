//! The measuring half of the benchmark. Everything it prints is one JSON object per line, and every
//! time is milliseconds of the performance counter, the clock Python's `perf_counter` also reads.
//!
//! `sample` starts a program in a job and follows its processes. `diff` finds the changed tiles in raw
//! frames from a file. `window` watches and drives a real window and refuses to run without `--windows`.

mod deny;
mod diff;
mod process;
mod sample;
mod window;

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub fn ticks_ms(ticks: i64) -> f64 {
    static FREQUENCY: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    let per_ms = FREQUENCY.get_or_init(|| {
        let mut f = 0;
        // SAFETY: writes one i64.
        unsafe { QueryPerformanceFrequency(&mut f) }.expect("the performance counter");
        f as f64 / 1000.0
    });
    ticks as f64 / per_ms
}

pub fn now_ms() -> f64 {
    let mut ticks = 0;
    // SAFETY: writes one i64.
    unsafe { QueryPerformanceCounter(&mut ticks) }.expect("the performance counter");
    ticks_ms(ticks)
}

pub fn emit(out: &std::sync::Mutex<dyn std::io::Write + Send>, value: &serde_json::Value) {
    let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
    // A closed pipe means the runner is gone; the job then ends the measured program.
    if std::io::Write::write_fmt(&mut *out, format_args!("{value}\n"))
        .and_then(|()| out.flush())
        .is_err()
    {
        std::process::exit(3);
    }
}

/// A copy of this program named like Python stands first in the PATH of every measured app. There the
/// real `python` can be the install manager's alias, which downloads and registers a Python for a new
/// profile.
fn stand_in(program: &str) -> Option<String> {
    let name = std::path::Path::new(program)
        .file_stem()?
        .to_str()?
        .to_lowercase();
    ["python", "python3", "pythonw", "py", "pyw", "pymanager"]
        .contains(&name.as_str())
        .then_some(name)
}

fn main() {
    let program = std::env::current_exe().unwrap_or_default();
    if let Some(name) = stand_in(&program.to_string_lossy()) {
        eprintln!(
            "ochre-bench: `{name}` was started with a redirected profile; it is blocked here on purpose."
        );
        std::process::exit(97);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("sample") => sample::run(&args[1..]),
        Some("deny") => deny::run(&args[1..]),
        // For the test of `deny`: whether this process may list a folder.
        Some("look") => {
            let kind =
                std::fs::read_dir(args.get(1).map_or("", String::as_str)).map_err(|e| e.kind());
            println!(
                "{}",
                kind.map_or_else(|k| format!("{k:?}"), |_| "open".into())
            );
            Ok(())
        }
        Some("diff") => diff::run(&args[1..]),
        Some("window") => window::run(&args[1..]),
        _ => Err("usage: ochre-bench-helper sample|diff|deny|window ...".into()),
    };
    if let Err(message) = result {
        eprintln!("{message}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stands_in_for_python_only() {
        assert_eq!(
            super::stand_in(r"C:\x\Python3.EXE").as_deref(),
            Some("python3")
        );
        assert_eq!(super::stand_in(r"C:\x\ochre-bench-helper.exe"), None);
    }
}
