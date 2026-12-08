//! [`WinPlatform`]: the real [`Platform`]. Off Windows it scans nothing and refuses to launch,
//! which keeps the workspace building and testable on a Mac.

use std::path::PathBuf;
#[cfg(windows)]
use std::sync::Arc;

use respawn_core::audio::AudioBackend;
use respawn_core::gacha::GachaGame;
use respawn_core::gamemode::SystemBackend;
use respawn_core::model::Launch;
use respawn_core::platform::{Platform, PlatformError};
use respawn_core::saves::SaveEnv;
use respawn_core::scan::ScanOutcome;
use respawn_core::scan::battlenet::{client_exe_from_entries, scan_battlenet};
use respawn_core::scan::epic::scan_epic;
use respawn_core::scan::gog::scan_gog;
use respawn_core::scan::steam::scan_steam;
use respawn_core::scan::ubisoft::scan_ubisoft;
use respawn_core::store::Settings;
use respawn_core::watch::ProcInfo;

use crate::locate;

const DATA_DIR_NAME: &str = "Respawn";

#[derive(Debug, Default)]
pub struct WinPlatform;

impl WinPlatform {
    pub fn new() -> Self {
        WinPlatform
    }
}

/// Quotes one argument the way `CommandLineToArgvW` reads it back.
#[cfg(any(windows, test))]
pub(crate) fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

impl Platform for WinPlatform {
    fn name(&self) -> &'static str {
        "windows"
    }

    /// One outcome per store that was found. A store that is not installed is simply absent.
    fn scan(&self, settings: &Settings) -> Vec<ScanOutcome> {
        let mut out = Vec::new();
        let steam = settings
            .steam_root
            .clone()
            .filter(|p| p.is_dir())
            .or_else(locate::steam_root);
        if let Some(root) = steam {
            out.push(scan_steam(&root));
        }
        if let Some(dir) = locate::epic_manifest_dir() {
            out.push(scan_epic(&dir));
        }
        let uninstall = locate::uninstall_entries();
        if !uninstall.is_empty() {
            out.push(scan_gog(&uninstall));
        }
        let ubisoft = locate::ubisoft_entries();
        if !ubisoft.is_empty() {
            out.push(scan_ubisoft(&ubisoft));
        }
        // Battle.net has no registry key of its own besides its Uninstall entries.
        let client = client_exe_from_entries(&uninstall);
        let battlenet = scan_battlenet(&uninstall, client.as_deref());
        if !battlenet.games.is_empty() || !battlenet.warnings.is_empty() {
            out.push(battlenet);
        }
        out
    }

    fn launch(&self, launch: &Launch) -> Result<(), PlatformError> {
        #[cfg(windows)]
        {
            crate::shell::launch(launch)
        }
        #[cfg(not(windows))]
        {
            let _ = launch;
            Err(PlatformError::Unsupported("launch needs Windows".into()))
        }
    }

    fn processes(&self) -> Vec<ProcInfo> {
        #[cfg(windows)]
        {
            crate::proc::list()
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    fn audio(&self) -> Box<dyn AudioBackend> {
        Box::new(crate::audio::WinAudio::new())
    }

    fn system(&self) -> Box<dyn SystemBackend> {
        Box::new(crate::system::WinSystem::new())
    }

    fn gacha_install_hints(&self, game: &'static GachaGame) -> Vec<PathBuf> {
        locate::gacha_install_hints(game)
    }

    /// The HoYoLAB cookie, encrypted with DPAPI for the current Windows user, in
    /// `<data>/hoyolab.bin`. Off Windows the trait default keeps it in memory.
    #[cfg(windows)]
    fn hoyolab_secrets(&self) -> Arc<dyn respawn_core::hoyolab::SecretStore> {
        Arc::new(crate::secret::DpapiStore::new(
            self.data_dir().join("hoyolab.bin"),
        ))
    }

    /// Known folders from the shell and the Steam folder from the registry.
    fn saves_env(&self) -> SaveEnv {
        #[cfg(windows)]
        {
            crate::shell::saves_env()
        }
        #[cfg(not(windows))]
        {
            SaveEnv::from_system()
        }
    }

    fn data_dir(&self) -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join(DATA_DIR_NAME)
    }

    fn utc_offset_secs(&self) -> i64 {
        #[cfg(windows)]
        {
            crate::shell::utc_offset_secs()
        }
        #[cfg(not(windows))]
        {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_round_trips_the_usual_cases() {
        assert_eq!(quote_arg("-windowed"), "-windowed");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_arg(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(quote_arg(r"C:\plain\"), r"C:\plain\");
    }

    #[test]
    fn off_windows_scan_is_empty_and_launch_unsupported() {
        if cfg!(windows) {
            return;
        }
        let p = WinPlatform::new();
        assert!(p.scan(&Settings::default()).is_empty());
        assert!(p.processes().is_empty());
        assert!(matches!(
            p.launch(&Launch::Uri("steam://x".into())),
            Err(PlatformError::Unsupported(_))
        ));
        assert!(p.audio().state().is_err());
    }
}
