//! Shared by the `ochre` (console: CLI, `serve`, `mcp`) and `ochre-app` (windowed, no
//! console on Windows) binaries.

pub mod owner;

use std::process::ExitCode;

/// Runs the desktop window as the engine owner until it closes.
#[cfg(feature = "ui")]
pub fn desktop(rt: &tokio::runtime::Runtime, ui_args: Vec<String>) -> anyhow::Result<ExitCode> {
    let (ochre, _lock) = rt.block_on(owner::become_owner(0))?;
    ochre_ui::run(ochre, rt.handle().clone(), ui_args)?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(feature = "ui"))]
pub fn desktop(_rt: &tokio::runtime::Runtime, _ui_args: Vec<String>) -> anyhow::Result<ExitCode> {
    anyhow::bail!(
        "this build has no desktop UI; rebuild with `--features ui`, or run `ochre serve`"
    )
}
