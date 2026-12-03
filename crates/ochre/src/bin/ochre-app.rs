//! The desktop window without a console window on Windows. `ochre` with no arguments does the
//! same from a terminal. Errors go to `<home>/ochre-app.log`, since there is no console.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    let _trace = ochre::init_tracing(true);
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(anyhow::Error::from)
        .and_then(|rt| ochre::desktop(&rt, vec![]));
    result.unwrap_or_else(|e| {
        let home = ochre_engine::paths::home();
        let _ = std::fs::create_dir_all(&home);
        let _ = std::fs::write(
            home.join("ochre-app.log"),
            format!(
                "{e:#}
"
            ),
        );
        ExitCode::FAILURE
    })
}
