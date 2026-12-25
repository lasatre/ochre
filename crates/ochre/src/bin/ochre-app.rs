//! The desktop window without a console window on Windows. `ochre` with no arguments does the
//! same from a terminal. Errors go to `<home>/ochre-app.log`, since there is no console.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    ochre_engine::compat_layer::keep_detectors_from_children();
    ochre_engine::clean_env::adopt();
    let link = ochre::link_arg();
    let _trace = ochre::init_tracing(true);
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(anyhow::Error::from)
        .and_then(|rt| {
            // A prompt link goes to the Ochre that is already open; only without one does this
            // process become the app.
            if let Some(url) = &link {
                match rt.block_on(ochre::forward_link(url)) {
                    Ok(true) => return Ok(ExitCode::SUCCESS),
                    Ok(false) => {}
                    Err(message) => {
                        ochre::show_startup_error(&message);
                        return Ok(ExitCode::FAILURE);
                    }
                }
            }
            ochre::desktop(&rt, vec![], link)
        });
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
        let code = ochre::exit_code_for(&e);
        if code == ochre_engine::policy::EXIT_CODE_MANAGED_POLICY {
            ochre::show_startup_error(&format!("{e:#}"));
        }
        ExitCode::from(code)
    })
}
