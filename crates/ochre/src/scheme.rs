//! `ochre scheme register|unregister`: the per-user `ochre://` URL scheme (HKCU, no admin rights)
//! for builds that did not come from the MSI, which registers the same keys. Prompt links
//! (`ochre://new?prompt=...`) then open in the running Ochre. On Linux it is a desktop entry.

use clap::Subcommand;

#[derive(Subcommand)]
pub enum SchemeCmd {
    /// Point `ochre://` links at this build's `ochre-app.exe` (or `ochre.exe`).
    Register,
    /// Remove the `ochre://` registration.
    Unregister,
}

/// The command a link runs: `"<exe>" "%1"`.
pub fn command_line(exe: &std::path::Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

/// The program that should open links: `ochre-app.exe` (no console window) beside this
/// executable when there is one.
pub fn handler_exe() -> anyhow::Result<std::path::PathBuf> {
    let me = ochre_engine::clean_env::stable_exe()?;
    if ochre_engine::clean_env::is_image() {
        return Ok(me);
    }
    let app = me.with_file_name(if cfg!(windows) {
        "ochre-app.exe"
    } else {
        "ochre-app"
    });
    Ok(if app.exists() { app } else { me })
}

#[cfg(windows)]
pub fn register_at(key: &str, command: &str) -> std::io::Result<()> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_WRITE};
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (root, _) = hkcu.create_subkey_with_flags(key, KEY_WRITE)?;
    root.set_value("", &"URL:Ochre prompt link")?;
    root.set_value("URL Protocol", &"")?;
    let (command_key, _) = root.create_subkey_with_flags(r"shell\open\command", KEY_WRITE)?;
    command_key.set_value("", &command)
}

#[cfg(windows)]
pub fn unregister_at(key: &str) -> std::io::Result<bool> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    match RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(key) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub const KEY: &str = r"Software\Classes\ochre";

pub fn run(cmd: SchemeCmd) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        match cmd {
            SchemeCmd::Register => {
                let exe = handler_exe()?;
                register_at(KEY, &command_line(&exe))?;
                println!("ochre:// links open with {}", exe.display());
            }
            SchemeCmd::Unregister => println!(
                "{}",
                if unregister_at(KEY)? {
                    "Removed the ochre:// registration."
                } else {
                    "ochre:// was not registered."
                }
            ),
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let home = ochre_engine::paths::home();
        match cmd {
            SchemeCmd::Register => {
                let exe = handler_exe()?;
                let entry = crate::desktop_entry::register(&home, &exe)?;
                println!(
                    "ochre:// links open with {} ({})",
                    exe.display(),
                    entry.display()
                );
            }
            SchemeCmd::Unregister => println!(
                "{}",
                if crate::desktop_entry::unregister(&home)? {
                    "Removed the ochre:// registration."
                } else {
                    "ochre:// was not registered."
                }
            ),
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = cmd;
        anyhow::bail!(
            "URL scheme registration is for Windows and Linux; this machine reports '{}'.",
            std::env::consts::OS
        )
    }
}

#[cfg(all(test, windows))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    #[test]
    fn registering_writes_the_open_command_and_unregistering_removes_it() {
        // A throwaway key, never the real `ochre` one.
        let key = format!(r"Software\Classes\ochre-test-{}", std::process::id());
        let command = command_line(std::path::Path::new(r"C:\Ochre\ochre-app.exe"));
        register_at(&key, &command).unwrap();
        let read = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(format!(r"{key}\shell\open\command"))
            .unwrap();
        let value: String = read.get_value("").unwrap();
        assert_eq!(value, "\"C:\\Ochre\\ochre-app.exe\" \"%1\"");
        let root = RegKey::predef(HKEY_CURRENT_USER).open_subkey(&key).unwrap();
        assert!(root.get_value::<String, _>("URL Protocol").is_ok());
        assert!(unregister_at(&key).unwrap());
        assert!(!unregister_at(&key).unwrap());
    }
}
