//! Windows platform for Respawn: library discovery, process list, launching, per-app audio,
//! tray icon, autostart and single-instance. Off Windows every function compiles but reports
//! nothing / `Err(WinError::Unsupported)`, so the workspace builds on a Mac.
//!
//! Rule for everything here: an OS error is logged and that item skipped; nothing panics and
//! no system data is unwrapped.

pub mod audio;
pub mod autostart;
pub mod locate;
pub mod platform;
pub mod redact;
pub mod single_instance;
pub mod system;
pub mod tray;

#[cfg(windows)]
mod com;
#[cfg(windows)]
mod policy_config;
#[cfg(windows)]
mod proc;
#[cfg(windows)]
mod secret;
#[cfg(windows)]
mod shell;
#[cfg(windows)]
mod version;

pub use platform::WinPlatform;

#[cfg(windows)]
pub use shell::{attach_parent_console, set_dpi_awareness};

/// Makes the process per-monitor DPI aware. Call first thing in `main`.
#[cfg(not(windows))]
pub fn set_dpi_awareness() {}

/// Attaches to the console of the parent process so a GUI-subsystem build can print.
#[cfg(not(windows))]
pub fn attach_parent_console() {}

#[derive(Debug, thiserror::Error)]
pub enum WinError {
    #[error("not supported on this platform")]
    Unsupported,
    #[error("{0}")]
    Os(String),
}

/// `FileDescription` from an exe's version resource, trimmed; `None` if absent.
/// Off Windows there is no version resource to read.
pub fn file_description(path: &std::path::Path) -> Option<String> {
    #[cfg(windows)]
    {
        version::file_description(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}
