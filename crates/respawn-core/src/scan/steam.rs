use std::path::{Path, PathBuf};

use super::ScanOutcome;
use crate::model::{Cover, Game, GameId, Launch, Source};
use crate::pathutil;
use crate::vdf::{self, Vdf};

// Format knowledge, gathered here so it is easy to adjust after checking a real machine.
/// Where `libraryfolders.vdf` lives under the Steam root, tried in order.
const LIBRARY_FOLDERS_FILES: &[&str] =
    &["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"];
/// Drop manifests whose `StateFlags` lack the "fully installed" bit. Set to `false` to disable.
const REQUIRE_INSTALLED_FLAG: bool = true;
const STATE_FLAG_FULLY_INSTALLED: u64 = 4;
/// Steamworks Common Redistributables and similar tooling.
const IGNORED_APP_IDS: &[&str] = &["228980"];
const IGNORED_NAME_PREFIXES: &[&str] = &["Steamworks Common", "Proton ", "Steam Linux Runtime"];
const COVER_URL: &str =
    "https://shared.steamstatic.com/store_item_assets/steam/apps/{appid}/library_600x900.jpg";
const LAUNCH_URI: &str = "steam://rungameid/{appid}";
const COVER_FILE: &str = "library_600x900.jpg";
const LIBRARY_CACHE: &str = "appcache/librarycache";
const COVER_SEARCH_DEPTH: usize = 2;

/// Library paths from `libraryfolders.vdf`, new format (`"0" { "path" ... }`) and old format
/// (`"1" "D:\\Games"`). Escapes are already removed by the VDF parser.
pub fn parse_library_folders(text: &str) -> Vec<PathBuf> {
    let Ok(root) = vdf::parse(text) else {
        return Vec::new();
    };
    let folders = root.get("libraryfolders").unwrap_or(&root);
    let mut out: Vec<PathBuf> = Vec::new();
    for (key, value) in folders.entries() {
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let path = match value {
            Vdf::Str(p) => Some(p.as_str()),
            Vdf::Map(_) => value.get_str("path"),
        };
        if let Some(p) = path.filter(|p| !p.is_empty()) {
            let p = PathBuf::from(p);
            if !out.iter().any(|o| same_path(o, &p)) {
                out.push(p);
            }
        }
    }
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    pathutil::path_components(a) == pathutil::path_components(b)
}

pub fn parse_app_manifest(text: &str, library: &Path) -> Option<Game> {
    let root = vdf::parse(text).ok()?;
    let state = root.get("AppState")?;
    let appid = state.get_str("appid")?.trim();
    let name = state.get_str("name")?.trim();
    let installdir = state.get_str("installdir")?.trim();
    if appid.is_empty() || name.is_empty() || installdir.is_empty() {
        return None;
    }
    if REQUIRE_INSTALLED_FLAG {
        let flags = state
            .get_str("StateFlags")
            .and_then(|f| f.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if flags & STATE_FLAG_FULLY_INSTALLED == 0 {
            return None;
        }
    }
    if IGNORED_APP_IDS.contains(&appid) || IGNORED_NAME_PREFIXES.iter().any(|p| name.starts_with(p))
    {
        return None;
    }
    Some(Game {
        id: GameId::new(Source::Steam, appid),
        source: Source::Steam,
        title: name.to_string(),
        install_dir: Some(library.join("steamapps").join("common").join(installdir)),
        exe: None,
        launch: Launch::Uri(LAUNCH_URI.replace("{appid}", appid)),
        cover: Cover {
            local: None,
            remote: Some(COVER_URL.replace("{appid}", appid)),
        },
        size_bytes: state
            .get_str("SizeOnDisk")
            .and_then(|s| s.trim().parse().ok()),
    })
}

fn find_named(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let mut subdirs = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            subdirs.push(p);
        } else if e.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
            return Some(p);
        }
    }
    if depth == 0 {
        return None;
    }
    subdirs
        .into_iter()
        .find_map(|d| find_named(&d, name, depth - 1))
}

pub fn find_local_cover(steam_root: &Path, appid: &str) -> Option<PathBuf> {
    let cache = steam_root.join(LIBRARY_CACHE);
    let flat = cache.join(format!("{appid}_{COVER_FILE}"));
    if flat.is_file() {
        return Some(flat);
    }
    let dir = cache.join(appid);
    let nested = dir.join(COVER_FILE);
    if nested.is_file() {
        return Some(nested);
    }
    find_named(&dir, COVER_FILE, COVER_SEARCH_DEPTH)
}

pub fn scan_steam(steam_root: &Path) -> ScanOutcome {
    let mut out = ScanOutcome::default();
    let mut libraries = vec![steam_root.to_path_buf()];
    let mut found = false;
    for rel in LIBRARY_FOLDERS_FILES {
        let file = steam_root.join(rel);
        if let Ok(text) = std::fs::read_to_string(&file) {
            found = true;
            for lib in parse_library_folders(&text) {
                if !libraries.iter().any(|l| same_path(l, &lib)) {
                    libraries.push(lib);
                }
            }
            break;
        }
    }
    if !found {
        out.warnings.push(format!(
            "steam: no libraryfolders.vdf under {}",
            steam_root.display()
        ));
    }
    for lib in libraries {
        let steamapps = lib.join("steamapps");
        let Ok(rd) = std::fs::read_dir(&steamapps) else {
            out.warnings
                .push(format!("steam: cannot read {}", steamapps.display()));
            continue;
        };
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let n = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                n.starts_with("appmanifest_") && n.ends_with(".acf")
            })
            .collect();
        files.sort();
        for f in files {
            match std::fs::read_to_string(&f) {
                Ok(text) => {
                    if let Some(mut g) = parse_app_manifest(&text, &lib) {
                        let appid = g.id.as_str().trim_start_matches("steam:").to_string();
                        g.cover.local = find_local_cover(steam_root, &appid);
                        out.games.push(g);
                    }
                }
                Err(e) => out.warnings.push(format!("steam: {}: {e}", f.display())),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn manifest(appid: &str, name: &str, flags: u32) -> String {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{appid}\"\n\t\"name\"\t\t\"{name}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\"installdir\"\t\t\"{name}\"\n\t\"SizeOnDisk\"\t\t\"1000\"\n}}\n"
        )
    }

    #[test]
    fn library_folders_new_and_old() {
        let new = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"apps\" { \"1\" \"2\" }\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}";
        let v = parse_library_folders(new);
        assert_eq!(
            v,
            [
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\SteamLibrary")
            ]
        );
        let old = "\"LibraryFolders\"\n{\n\t\"TimeNextStatsReport\"\t\"123\"\n\t\"1\"\t\t\"E:\\\\Games\\\\Steam\"\n}";
        assert_eq!(
            parse_library_folders(old),
            [PathBuf::from(r"E:\Games\Steam")]
        );
        assert!(parse_library_folders("garbage {").is_empty());
    }

    #[test]
    fn app_manifest_full() {
        let g =
            parse_app_manifest(&manifest("1245620", "ELDEN RING", 4), Path::new("D:/Lib")).unwrap();
        assert_eq!(g.id, GameId("steam:1245620".into()));
        assert_eq!(g.title, "ELDEN RING");
        assert_eq!(g.size_bytes, Some(1000));
        assert_eq!(g.launch, Launch::Uri("steam://rungameid/1245620".into()));
        assert!(
            g.cover
                .remote
                .unwrap()
                .contains("/1245620/library_600x900.jpg")
        );
        assert!(
            g.install_dir
                .unwrap()
                .ends_with("steamapps/common/ELDEN RING")
        );
    }

    #[test]
    fn app_manifest_skips() {
        let lib = Path::new("D:/Lib");
        assert!(parse_app_manifest(&manifest("1", "Half Installed", 1026), lib).is_none());
        assert!(
            parse_app_manifest(
                &manifest("228980", "Steamworks Common Redistributables", 4),
                lib
            )
            .is_none()
        );
        assert!(parse_app_manifest(&manifest("2", "Proton 9.0", 4), lib).is_none());
        assert!(parse_app_manifest("\"AppState\" { \"appid\" \"3\" }", lib).is_none());
    }

    #[test]
    fn local_cover_three_layouts() {
        let t = tempfile::tempdir().unwrap();
        let c = t.path().join("appcache/librarycache");
        fs::create_dir_all(c.join("20/abc/def")).unwrap();
        fs::create_dir_all(c.join("30")).unwrap();
        fs::write(c.join("10_library_600x900.jpg"), b"x").unwrap();
        fs::write(c.join("30/library_600x900.jpg"), b"x").unwrap();
        fs::write(c.join("20/abc/library_600x900.jpg"), b"x").unwrap();
        assert_eq!(
            find_local_cover(t.path(), "10"),
            Some(c.join("10_library_600x900.jpg"))
        );
        assert_eq!(
            find_local_cover(t.path(), "30"),
            Some(c.join("30/library_600x900.jpg"))
        );
        assert_eq!(
            find_local_cover(t.path(), "20"),
            Some(c.join("20/abc/library_600x900.jpg"))
        );
        assert_eq!(find_local_cover(t.path(), "99"), None);
    }

    #[test]
    fn scan_two_libraries() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("Steam");
        let lib2 = t.path().join("Lib2");
        for p in [&root, &lib2] {
            fs::create_dir_all(p.join("steamapps")).unwrap();
        }
        let esc = |p: &Path| p.to_string_lossy().replace('\\', "\\\\");
        fs::write(
            root.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} }}",
                esc(&root),
                esc(&lib2)
            ),
        )
        .unwrap();
        fs::write(
            root.join("steamapps/appmanifest_10.acf"),
            manifest("10", "Alpha", 4),
        )
        .unwrap();
        fs::write(
            lib2.join("steamapps/appmanifest_20.acf"),
            manifest("20", "Beta", 4),
        )
        .unwrap();
        fs::write(
            lib2.join("steamapps/appmanifest_30.acf"),
            manifest("30", "Gamma", 2),
        )
        .unwrap();
        fs::write(lib2.join("steamapps/appmanifest_40.acf"), "not vdf {").unwrap();
        fs::create_dir_all(root.join("appcache/librarycache")).unwrap();
        fs::write(
            root.join("appcache/librarycache/20_library_600x900.jpg"),
            b"x",
        )
        .unwrap();
        let out = scan_steam(&root);
        let titles: Vec<_> = out.games.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["Alpha", "Beta"]);
        assert!(out.games[0].cover.local.is_none());
        assert!(out.games[1].cover.local.is_some());
    }

    #[test]
    fn scan_without_libraryfolders_uses_root() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("steamapps")).unwrap();
        fs::write(
            t.path().join("steamapps/appmanifest_10.acf"),
            manifest("10", "Alpha", 4),
        )
        .unwrap();
        let out = scan_steam(t.path());
        assert_eq!(out.games.len(), 1);
        assert_eq!(out.warnings.len(), 1);
    }

    #[test]
    fn libraryfolders_fallback_in_config() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("config")).unwrap();
        fs::create_dir_all(t.path().join("steamapps")).unwrap();
        fs::write(
            t.path().join("config/libraryfolders.vdf"),
            "\"libraryfolders\" { }",
        )
        .unwrap();
        fs::write(
            t.path().join("steamapps/appmanifest_10.acf"),
            manifest("10", "Alpha", 4),
        )
        .unwrap();
        let out = scan_steam(t.path());
        assert_eq!(out.games.len(), 1);
        assert!(out.warnings.is_empty());
    }
}
