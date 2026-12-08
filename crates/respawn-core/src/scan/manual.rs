use std::path::{Path, PathBuf};

use crate::model::{Cover, Game, GameId, Launch, Source};
use crate::pathutil;

/// Exe names (without `.exe`, lowercase) that say nothing about the game; the folder name is
/// a better title for them.
const GENERIC_EXE_NAMES: &[&str] = &[
    "game",
    "launcher",
    "start",
    "launch",
    "play",
    "run",
    "main",
    "client",
    "app",
    "win64-shipping",
];

/// Folder names (lowercase) under a game's own folder that say nothing about the game:
/// `Foo\Binaries\Win64\game.exe` should be titled "Foo".
const GENERIC_DIR_NAMES: &[&str] = &["win64", "win32", "x64", "x86", "bin", "binaries", "release"];

/// Unreal Engine exes are named `<Project>-Win64-Shipping.exe`.
const SHIPPING_SUFFIX: &str = "-win64-shipping";

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// `(parent, file name)` split on either separator, so Windows paths work on any host.
fn split_parent(path: &str) -> (Option<&str>, &str) {
    let path = path.trim_end_matches(['/', '\\']);
    match path.rfind(['/', '\\']) {
        Some(i) => {
            let parent = &path[..i];
            // `C:\x.exe` has parent `C:\`; `/x` has parent `/`.
            let parent_end = if parent.is_empty() || parent.ends_with(':') {
                i + 1
            } else {
                i
            };
            (Some(&path[..parent_end]), &path[i + 1..])
        }
        None => (None, path),
    }
}

fn file_stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 && name[i..].eq_ignore_ascii_case(".exe") => &name[..i],
        _ => name,
    }
}

/// A game added by hand from its exe. `file_description` is the version-info
/// `FileDescription` (Windows backend), empty or `None` when the file has none.
/// The id comes from the path (case and separators ignored), so adding the same file twice
/// gives the same game.
pub fn manual_game_from_exe(path: &Path, file_description: Option<String>) -> Game {
    let full = path.to_string_lossy();
    let key = pathutil::components(&full).join("\\");
    let id = GameId::new(
        Source::Manual,
        &format!("{:016x}", fnv1a_64(key.as_bytes())),
    );

    let (parent, file) = split_parent(&full);
    let stem = file_stem(file);
    let title = file_description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let generic = GENERIC_EXE_NAMES.contains(&stem.to_lowercase().as_str());
            if !generic {
                let lower = stem.to_lowercase();
                return lower
                    .strip_suffix(SHIPPING_SUFFIX)
                    .filter(|p| !p.is_empty())
                    .map(|p| stem[..p.len()].to_string());
            }
            // Climb past folders like `Binaries\Win64` to the game's own folder.
            let mut dir = parent;
            while let Some(d) = dir {
                let (up, name) = split_parent(d);
                if name.is_empty() || name.ends_with(':') {
                    return None;
                }
                if !GENERIC_DIR_NAMES.contains(&name.to_lowercase().as_str()) {
                    return Some(name.to_string());
                }
                dir = up;
            }
            None
        })
        .unwrap_or_else(|| stem.to_string());

    let dir = parent.map(PathBuf::from);
    Game {
        id,
        source: Source::Manual,
        title,
        install_dir: dir.clone(),
        exe: Some(path.to_path_buf()),
        launch: Launch::Exe {
            path: path.to_path_buf(),
            args: Vec::new(),
            cwd: dir,
        },
        cover: Cover::default(),
        size_bytes: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(path: &str, desc: Option<&str>) -> Game {
        manual_game_from_exe(Path::new(path), desc.map(Into::into))
    }

    #[test]
    fn title_rules() {
        // Description wins, trimmed.
        assert_eq!(
            g(r"C:\Games\Foo\foo.exe", Some("  Foo Deluxe ")).title,
            "Foo Deluxe"
        );
        // Empty description: file name without extension.
        assert_eq!(g(r"C:\Games\Foo\FooQuest.exe", Some("")).title, "FooQuest");
        assert_eq!(g(r"C:\Games\Foo\FooQuest.EXE", None).title, "FooQuest");
        // Generic exe name: the folder.
        assert_eq!(g(r"C:\Games\Hades II\Game.exe", None).title, "Hades II");
        assert_eq!(
            g(r"C:\Games\Hades II\launcher.exe", Some("  ")).title,
            "Hades II"
        );
        assert_eq!(
            g("/games/Dark Souls/Win64-Shipping.exe", None).title,
            "Dark Souls"
        );
        // Generic folders are skipped; UE shipping exes lose their suffix.
        assert_eq!(
            g(r"C:\Games\Stray\Binaries\Win64\game.exe", None).title,
            "Stray"
        );
        assert_eq!(
            g(r"C:\Games\X\Hogwarts-Win64-Shipping.exe", None).title,
            "Hogwarts"
        );
        // Generic but nothing above it.
        assert_eq!(g(r"C:\start.exe", None).title, "start");
        assert_eq!(g("game.exe", None).title, "game");
        // A name that merely contains a generic word is not generic.
        assert_eq!(g(r"C:\Games\Foo\gamefoo.exe", None).title, "gamefoo");
    }

    #[test]
    fn paths_and_launch() {
        let x = g(r"C:\Games\Foo\foo.exe", None);
        assert_eq!(x.source, Source::Manual);
        assert_eq!(x.install_dir, Some(PathBuf::from(r"C:\Games\Foo")));
        assert_eq!(x.exe, Some(PathBuf::from(r"C:\Games\Foo\foo.exe")));
        assert_eq!(
            x.launch,
            Launch::Exe {
                path: PathBuf::from(r"C:\Games\Foo\foo.exe"),
                args: Vec::new(),
                cwd: Some(PathBuf::from(r"C:\Games\Foo")),
            }
        );
        assert_eq!(
            g(r"C:\foo.exe", None).install_dir,
            Some(PathBuf::from(r"C:\"))
        );
        assert_eq!(
            g("/opt/foo.exe", None).install_dir,
            Some(PathBuf::from("/opt"))
        );
        assert_eq!(g("foo.exe", None).install_dir, None);
    }

    #[test]
    fn id_ignores_case_and_separators() {
        let a = g(r"C:\Games\Foo\foo.exe", None);
        let b = g("c:/games/FOO/Foo.EXE", Some("other title"));
        assert_eq!(a.id, b.id);
        assert!(a.id.as_str().starts_with("manual:"));
        assert_eq!(a.id.as_str().len(), "manual:".len() + 16);
        assert_ne!(a.id, g(r"C:\Games\Foo\bar.exe", None).id);
        // FNV-1a 64 of "" is its offset basis; guards against a changed hash.
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
