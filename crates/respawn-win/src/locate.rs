//! Where the stores keep their data, read from the registry and environment. Off Windows every
//! function answers "nothing found".

use std::path::PathBuf;

use respawn_core::scan::UninstallEntry;
use respawn_core::scan::ubisoft::UbisoftEntry;

/// Steam install folder: `HKCU\Software\Valve\Steam\SteamPath`, else
/// `HKLM\SOFTWARE\WOW6432Node\Valve\Steam\InstallPath`. Must exist on disk.
pub fn steam_root() -> Option<PathBuf> {
    imp::steam_root()
}

/// `%PROGRAMDATA%\Epic\EpicGamesLauncher\Data\Manifests`, when it exists.
pub fn epic_manifest_dir() -> Option<PathBuf> {
    let base = std::env::var_os("PROGRAMDATA").map(PathBuf::from)?;
    let dir = base.join(r"Epic\EpicGamesLauncher\Data\Manifests");
    dir.is_dir().then_some(dir)
}

/// Uninstall entries of all three hives (GOG and Battle.net pick out their own).
pub fn uninstall_entries() -> Vec<UninstallEntry> {
    imp::uninstall_entries()
}

/// `HKLM\SOFTWARE\(WOW6432Node\)ubisoft\Launcher\Installs\<id>`: the 32-bit view first, then
/// the 64-bit one; an id found in both counts once. Entries without an `InstallDir` are skipped.
pub fn ubisoft_entries() -> Vec<UbisoftEntry> {
    imp::ubisoft_entries()
}

/// "Windows 11 Pro 24H2 (build 26100.1234)" or the closest the registry gives.
pub fn windows_version() -> String {
    imp::windows_version()
}

/// `/` to `\`, trailing separators dropped.
pub fn normalize_win_path(raw: &str) -> PathBuf {
    let s = raw.trim().replace('/', "\\");
    PathBuf::from(s.trim_end_matches('\\'))
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

    const STEAM_HKCU: &str = r"Software\Valve\Steam";
    const STEAM_HKLM: &str = r"SOFTWARE\WOW6432Node\Valve\Steam";
    const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    const UNINSTALL_32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
    const NT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

    fn read(hive: &Key, path: &str, name: &str) -> Option<String> {
        let key = hive.open(path).ok()?;
        key.get_string(name).ok().filter(|s| !s.trim().is_empty())
    }

    pub fn steam_root() -> Option<PathBuf> {
        let candidates = [
            read(CURRENT_USER, STEAM_HKCU, "SteamPath"),
            read(LOCAL_MACHINE, STEAM_HKLM, "InstallPath"),
        ];
        candidates
            .into_iter()
            .flatten()
            .map(|s| normalize_win_path(&s))
            .find(|p| p.is_dir())
    }

    fn entries_under(hive: &Key, path: &str, out: &mut Vec<UninstallEntry>) {
        let Ok(root) = hive.open(path) else {
            return;
        };
        let Ok(names) = root.keys() else {
            return;
        };
        for name in names {
            let Ok(key) = root.open(&name) else {
                continue;
            };
            let get = |v: &str| key.get_string(v).ok().filter(|s| !s.trim().is_empty());
            out.push(UninstallEntry {
                key_name: name,
                publisher: get("Publisher"),
                install_location: get("InstallLocation").map(|s| normalize_win_path(&s)),
                display_name: get("DisplayName"),
                uninstall_string: get("UninstallString"),
            });
        }
    }

    pub fn uninstall_entries() -> Vec<UninstallEntry> {
        let mut out = Vec::new();
        entries_under(LOCAL_MACHINE, UNINSTALL, &mut out);
        entries_under(LOCAL_MACHINE, UNINSTALL_32, &mut out);
        entries_under(CURRENT_USER, UNINSTALL, &mut out);
        out
    }

    const UBISOFT_32: &str = r"SOFTWARE\WOW6432Node\ubisoft\Launcher\Installs";
    const UBISOFT_64: &str = r"SOFTWARE\ubisoft\Launcher\Installs";

    pub fn ubisoft_entries() -> Vec<UbisoftEntry> {
        let mut out: Vec<UbisoftEntry> = Vec::new();
        for path in [UBISOFT_32, UBISOFT_64] {
            let Ok(root) = LOCAL_MACHINE.open(path) else {
                continue;
            };
            let Ok(ids) = root.keys() else {
                continue;
            };
            for id in ids {
                if out.iter().any(|e| e.id == id) {
                    continue;
                }
                let dir = root
                    .open(&id)
                    .ok()
                    .and_then(|k| k.get_string("InstallDir").ok())
                    .filter(|s| !s.trim().is_empty());
                if let Some(dir) = dir {
                    out.push(UbisoftEntry {
                        id,
                        install_dir: normalize_win_path(&dir),
                    });
                }
            }
        }
        out
    }

    pub fn windows_version() -> String {
        let get = |n: &str| read(LOCAL_MACHINE, NT_VERSION, n);
        let name = get("ProductName").unwrap_or_else(|| "Windows".into());
        let display = get("DisplayVersion")
            .or_else(|| get("ReleaseId"))
            .unwrap_or_default();
        let build = get("CurrentBuildNumber").unwrap_or_default();
        let ubr = key_ubr();
        format!("{name} {display} (build {build}{ubr})")
    }

    fn key_ubr() -> String {
        LOCAL_MACHINE
            .open(NT_VERSION)
            .ok()
            .and_then(|k| k.get_u32("UBR").ok())
            .map(|u| format!(".{u}"))
            .unwrap_or_default()
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn steam_root() -> Option<PathBuf> {
        None
    }

    pub fn uninstall_entries() -> Vec<UninstallEntry> {
        Vec::new()
    }

    pub fn ubisoft_entries() -> Vec<UbisoftEntry> {
        Vec::new()
    }

    pub fn windows_version() -> String {
        format!("not Windows ({})", std::env::consts::OS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_path_is_normalised() {
        assert_eq!(
            normalize_win_path("c:/program files (x86)/steam/"),
            PathBuf::from(r"c:\program files (x86)\steam")
        );
        assert_eq!(
            normalize_win_path("  D:\\Steam\\ "),
            PathBuf::from(r"D:\Steam")
        );
    }
}
