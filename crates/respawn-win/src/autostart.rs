//! "Start with Windows": a value under `HKCU\...\Run` that launches the exe minimised to the
//! tray. Per user, no admin rights needed.

#[cfg(any(windows, test))]
use std::path::Path;

use crate::WinError;

#[cfg(windows)]
const VALUE_NAME: &str = "Respawn";
#[cfg(any(windows, test))]
const MINIMIZED_FLAG: &str = "--minimized";

/// The Run-key command: the quoted exe path plus `--minimized`.
#[cfg(any(windows, test))]
pub(crate) fn command_line(exe: &Path) -> String {
    format!("\"{}\" {MINIMIZED_FLAG}", exe.display())
}

/// Adds or removes the Run entry for the running exe. Removing an entry that is not there is
/// fine.
pub fn set(enabled: bool) -> Result<(), WinError> {
    imp::set(enabled)
}

/// True when the Run entry exists.
pub fn is_enabled() -> bool {
    imp::is_enabled()
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_registry::CURRENT_USER;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    pub fn set(enabled: bool) -> Result<(), WinError> {
        let os = |e: windows::core::Error| WinError::Os(format!("autostart: {e}"));
        if enabled {
            let exe = std::env::current_exe()
                .map_err(|e| WinError::Os(format!("autostart: current exe: {e}")))?;
            let key = CURRENT_USER.create(RUN_KEY).map_err(os)?;
            key.set_string(VALUE_NAME, command_line(&exe)).map_err(os)
        } else {
            let Ok(key) = CURRENT_USER.open(RUN_KEY) else {
                return Ok(());
            };
            if key.get_string(VALUE_NAME).is_err() {
                return Ok(());
            }
            key.remove_value(VALUE_NAME).map_err(os)
        }
    }

    pub fn is_enabled() -> bool {
        CURRENT_USER
            .open(RUN_KEY)
            .ok()
            .and_then(|k| k.get_string(VALUE_NAME).ok())
            .is_some()
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn set(_enabled: bool) -> Result<(), WinError> {
        Err(WinError::Unsupported)
    }

    pub fn is_enabled() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_command_quotes_the_exe() {
        assert_eq!(
            command_line(Path::new(r"C:\Program Files\Respawn\respawn.exe")),
            r#""C:\Program Files\Respawn\respawn.exe" --minimized"#
        );
    }

    #[test]
    fn off_windows_is_unsupported() {
        if !cfg!(windows) {
            assert!(matches!(set(true), Err(WinError::Unsupported)));
            assert!(!is_enabled());
        }
    }
}
