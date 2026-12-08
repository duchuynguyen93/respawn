//! Where the stores keep their data, read from the registry and environment. Off Windows every
//! function answers "nothing found".

use std::path::PathBuf;

use respawn_core::gacha::GachaGame;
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

/// Folders that may hold `game`: every path-like string under the game's registry keys and
/// under HoYoPlay's (two levels of sub-keys), made into a folder (a file path gives its parent),
/// plus `game_install_path=` from the `config.ini` of an old launcher folder. Nothing is checked
/// to exist here: the core does that when it looks for `<data_dir>`. Empty off Windows.
pub fn gacha_install_hints(game: &GachaGame) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    for line in imp::registry_strings(game) {
        let dir = hint_dir(&line.value);
        if let Some(ini) = imp::read_text(&dir.join("config.ini"))
            && let Some(p) = game_install_path_from_ini(&ini)
        {
            push(normalize_win_path(&p));
        }
        push(dir);
    }
    out
}

/// Raw registry strings the hints came from, for the probe: `HKCU\...\name = value`.
pub fn gacha_registry_dump(game: &GachaGame) -> Vec<String> {
    imp::registry_strings(game)
        .into_iter()
        .map(|l| format!("{}\\{} [{}] = {}", l.key, l.name, l.kind, l.value))
        .collect()
}

/// One string value found in the registry.
pub(crate) struct RegString {
    pub key: String,
    pub name: String,
    pub kind: &'static str,
    pub value: String,
}

/// `C:\a\b.exe` gives `C:\a`; a folder stays as it is.
pub(crate) fn hint_dir(value: &str) -> PathBuf {
    let normal = normalize_win_path(value.trim().trim_matches('"'));
    let text = normal.to_string_lossy().into_owned();
    // Cut by hand: `Path::parent` would not split a Windows path off Windows.
    let (head, last) = text.rsplit_once('\\').unwrap_or(("", &text));
    let is_file = last.rsplit_once('.').is_some_and(|(_, e)| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "exe" | "ico" | "ini" | "dll"
        )
    });
    if is_file && !head.is_empty() {
        PathBuf::from(head)
    } else {
        normal
    }
}

/// A string that is an absolute Windows path (`C:\...` or `C:/...`).
#[cfg(any(windows, test))]
pub(crate) fn looks_like_path(s: &str) -> bool {
    let b = s.trim().trim_matches('"').as_bytes();
    b.len() >= 4
        && b.len() < 520
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/')
        && !s.chars().any(char::is_control)
}

/// A binary registry value (Unity writes strings that way) as text: UTF-8, cut at the first NUL.
#[cfg(any(windows, test))]
pub(crate) fn text_from_bytes(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = std::str::from_utf8(&bytes[..end]).ok()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}

/// `game_install_path=...` of an old launcher's `config.ini`.
pub(crate) fn game_install_path_from_ini(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "game_install_path" && !v.trim().is_empty()).then(|| v.trim().to_string())
    })
}

/// `/` to `\`, trailing separators dropped.
pub fn normalize_win_path(raw: &str) -> PathBuf {
    let s = raw.trim().replace('/', "\\");
    PathBuf::from(s.trim_end_matches('\\'))
}

#[cfg(windows)]
mod imp {
    use super::*;
    use respawn_core::gacha::games::HOYOPLAY_REGISTRY;
    use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, Type};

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

    pub fn read_text(path: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn hive(name: &str) -> Option<&'static Key> {
        match name {
            "HKCU" => Some(CURRENT_USER),
            "HKLM" => Some(LOCAL_MACHINE),
            _ => None,
        }
    }

    fn collect(key: &Key, label: &str, depth: u32, out: &mut Vec<RegString>) {
        if let Ok(values) = key.values() {
            for (name, value) in values {
                let (kind, text) = match value.ty() {
                    Type::String | Type::ExpandString => (
                        "SZ",
                        String::try_from(value.clone())
                            .ok()
                            .filter(|s| !s.trim().is_empty()),
                    ),
                    Type::Bytes => ("BIN", text_from_bytes(&value)),
                    _ => continue,
                };
                if let Some(text) = text.filter(|t| looks_like_path(t)) {
                    out.push(RegString {
                        key: label.to_string(),
                        name,
                        kind,
                        value: text,
                    });
                }
            }
        }
        if depth == 0 {
            return;
        }
        let Ok(subs) = key.keys() else {
            return;
        };
        for sub in subs.take(40) {
            if let Ok(child) = key.open(&sub) {
                collect(&child, &format!("{label}\\{sub}"), depth - 1, out);
            }
        }
    }

    pub fn registry_strings(game: &GachaGame) -> Vec<RegString> {
        let mut out = Vec::new();
        for full in game.registry.iter().chain(HOYOPLAY_REGISTRY) {
            let Some((hive_name, path)) = full.split_once('\\') else {
                continue;
            };
            let Some(root) = hive(hive_name) else {
                continue;
            };
            if let Ok(key) = root.open(path) {
                collect(&key, full, 2, &mut out);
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

    pub fn read_text(_path: &std::path::Path) -> Option<String> {
        None
    }

    pub fn registry_strings(_game: &GachaGame) -> Vec<RegString> {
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
    fn registry_values_are_filtered_and_turned_into_folders() {
        assert!(looks_like_path(r"C:\Program Files\HoYoPlay"));
        assert!(looks_like_path("d:/Games/ZZZ"));
        assert!(looks_like_path("\"D:\\Games\""));
        assert!(!looks_like_path("1.2.3"));
        assert!(!looks_like_path(r"\\server\share"));
        assert!(!looks_like_path("C:"));
        assert_eq!(
            hint_dir(r"C:\Program Files\HoYoPlay\launcher.exe"),
            PathBuf::from(r"C:\Program Files\HoYoPlay")
        );
        assert_eq!(
            hint_dir("\"D:/Games/Star Rail Game/\""),
            PathBuf::from(r"D:\Games\Star Rail Game")
        );
        assert_eq!(
            text_from_bytes(b"D:\\Games\0\0\0"),
            Some("D:\\Games".to_string())
        );
        assert_eq!(text_from_bytes(b"\0"), None);
        assert_eq!(text_from_bytes(&[0xff, 0xfe]), None);
    }

    #[test]
    fn legacy_launcher_config_names_the_game_folder() {
        let ini = "[launcher]\r\ngame_install_path=D:\\Genshin Impact\\Genshin Impact Game\r\ngame_start_name=GenshinImpact.exe\r\n";
        assert_eq!(
            game_install_path_from_ini(ini),
            Some(r"D:\Genshin Impact\Genshin Impact Game".to_string())
        );
        assert_eq!(game_install_path_from_ini("game_install_path=\n"), None);
        assert_eq!(game_install_path_from_ini("other=1"), None);
    }

    #[test]
    fn off_windows_there_are_no_gacha_hints() {
        if cfg!(windows) {
            return;
        }
        for g in respawn_core::gacha::GAMES {
            assert!(gacha_install_hints(g).is_empty());
            assert!(gacha_registry_dump(g).is_empty());
        }
    }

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
