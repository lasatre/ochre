//! The desktop window without a console window on Windows. `hermit` with no arguments does the
//! same from a terminal. Errors go to `<home>/hermit-app.log`, since there is no console.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(anyhow::Error::from)
        .and_then(|rt| hermit::desktop(&rt, vec![]));
    result.unwrap_or_else(|e| {
        let home = hermit_engine::paths::home();
        let _ = std::fs::create_dir_all(&home);
        let _ = std::fs::write(
            home.join("hermit-app.log"),
            format!(
                "{e:#}
"
            ),
        );
        ExitCode::FAILURE
    })
}
