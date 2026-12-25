//! The desktop window without a console window on Windows. `ochre` with no arguments does the
//! same from a terminal. Errors go to `<home>/ochre-app.log`, since there is no console.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    ochre::app_main()
}
